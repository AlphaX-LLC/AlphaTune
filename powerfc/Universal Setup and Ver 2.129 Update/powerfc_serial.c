/**
 * @file powerfc_serial.c
 * @brief Apexi Power FC / FC-Datalogit Serial Communication Protocol Reference Implementation
 *
 * Reverse engineered from FC-Edit v2.129 (ModuleUtil, ModuleData, and Packet Engine)
 *
 * Architecture Summary:
 *  PC (FC-Edit) <--- RS-232 / USB (57600 baud, 8-N-1) ---> FC-Box <--- 8-Pin Mini-DIN ---> Apexi Power FC ECU
 *
 * Protocol Key Highlights:
 *  1. Serial config: 57600 baud, 8 data bits, no parity, 1 stop bit.
 *  2. Checksum: One's complement additive sum.
 *     The sum of all bytes in any valid packet (including length and checksum) modulo 256 is 0xFF.
 *  3. Request frame: [CommandByte] [TotalPacketLen] [Payload...] [Checksum]
 *  4. Response frame: [0x02] [TotalPacketLen] [StatusByte] [EchoedCommandByte] [Data...] [Checksum]
 *  5. Status codes: 0x00 = ACK/Success, 0x01..0x03 = Retry/Busy/Timeout, 0xF2 = Box Internal Error
 *  6. Single-cell write:
 *     - 8-bit:  [Cmd 0x31/0x32] [0x06] [IndexLow] [IndexHigh] [CellValue] [Checksum]
 *     - 16-bit: [Cmd 0x31/0x32] [0x07] [IndexLow] [IndexHigh] [ValueLow] [ValueHigh] [Checksum]
 *  7. Full Map Block write:
 *     - [Cmd] [TotalLen] [Payload: N bytes] [Checksum]
 */

#include <stdio.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>

#define POWERFC_BAUD_RATE           57600
#define POWERFC_STX_HEADER          0x02
#define POWERFC_CHECKSUM_TARGET     0xFF

/* Known ECU Table / Command IDs */
typedef enum {
    CMD_TELEMETRY_BASIC         = 0x00, /* Basic sensor telemetry query */
    CMD_WRITE_CELL_8BIT         = 0x31, /* Single cell live write (8-bit) */
    CMD_WRITE_CELL_16BIT        = 0x32, /* Single cell live write (16-bit) */
    CMD_SETTINGS_BANK3          = 0x33, /* Settings Bank 3 ('3') */
    CMD_SETTINGS_BANK4          = 0x34, /* Settings Bank 4 ('4') */
    CMD_SETTINGS_BANK5          = 0x35, /* Settings Bank 5 ('5') */
    CMD_SETTINGS_BANK6          = 0x36, /* Settings Bank 6 ('6') */
    CMD_SETTINGS_BANK9          = 0x39, /* Settings Bank 9 ('9') */
    CMD_SETTINGS_BANK10         = 0x3A, /* Settings Bank 10 (':') */
    CMD_SETTINGS_BANK11         = 0x3B, /* Settings Bank 11 (';') */
    CMD_MAP_INJ                 = 0x40, /* Fuel Injection 20x20 map ('@', 24 bytes/chunk) */
    CMD_MAP_IGN                 = 0x41, /* Ignition Timing Leading 20x20 map ('A', 24 bytes/chunk) */
    CMD_MAP_BASE                = 0x42, /* Base Fuel 20x20 map ('B', 16-bit, 0.004 ms/LSB) */
    CMD_MAP_LAT1                = 0x43, /* Auto-transmission map 1 ('C') */
    CMD_MAP_LAT2                = 0x44, /* Auto-transmission map 2 ('D') */
    CMD_KNOCK_SETTINGS          = 0x4B, /* Knock & Aux Settings ('K') */
    CMD_DWELL                   = 0x51, /* Dwell time vs RPM table ('Q') */
    CMD_AUX_ANALOG              = 0xAD, /* Auxiliary analog box inputs (AN1..AN8) */
    CMD_TELEMETRY_ADVANCED      = 0xDA  /* Advanced 32-byte Telemetry Stream */
} PowerFC_Command_t;

/* Status codes returned in Byte 2 of the response frame */
typedef enum {
    STATUS_OK                   = 0x00, /* Command accepted, valid payload follows */
    STATUS_ERROR_RETRY          = 0x01, /* Busy / Retry requested */
    STATUS_ERROR_INVALID        = 0x02, /* Invalid command or address */
    STATUS_ERROR_TIMEOUT        = 0x03, /* ECU communication timeout */
    STATUS_BOX_INTERNAL_ERR     = 0xF2  /* FC-Box hardware interface error */
} PowerFC_Status_t;

/**
 * @brief Computes the Power FC checksum byte for an outgoing packet.
 *
 * In FC-Edit (assembly at 0x00523224):
 *  Accumulator sums all bytes modulo 256.
 *  Checksum = (0xFF - (Sum % 256)) & 0xFF.
 *
 * Invariant: (Sum of all packet bytes including Checksum) % 256 == 0xFF.
 *
 * @param buffer Buffer of bytes preceding the checksum position.
 * @param len Total number of bytes preceding the checksum position.
 * @return uint8_t The checksum byte to append.
 */
uint8_t powerfc_compute_checksum(const uint8_t *buffer, size_t len) {
    uint32_t sum = 0;
    for (size_t i = 0; i < len; i++) {
        sum = (sum + buffer[i]) & 0xFF;
    }
    return (uint8_t)(0xFF - sum);
}

/**
 * @brief Validates an incoming response packet from the FC-Box.
 *
 * In FC-Edit (assembly at 0x00522582):
 *  Loops through all packet bytes (Header + Length + Status + EchoedCmd + Data + Checksum).
 *  Adds all bytes modulo 256.
 *  Packet is valid IF AND ONLY IF (Sum % 256) == 0xFF.
 *
 * @param packet Complete response packet.
 * @param len Length of the packet (as indicated by packet[1]).
 * @return true if checksum and header are valid, false otherwise.
 */
bool powerfc_verify_packet(const uint8_t *packet, size_t len) {
    if (len < 5) {
        return false; /* Minimum packet: STX + Len + Status + EchoedCmd + Checksum */
    }

    /* Verify Start-of-Packet header (Byte 0 == 0x02) */
    if (packet[0] != POWERFC_STX_HEADER) {
        return false;
    }

    /* Verify length field consistency */
    if (packet[1] != len) {
        return false;
    }

    /* Compute 8-bit additive sum across the entire packet */
    uint32_t sum = 0;
    for (size_t i = 0; i < len; i++) {
        sum = (sum + packet[i]) & 0xFF;
    }

    return (sum == POWERFC_CHECKSUM_TARGET);
}

/**
 * @brief Builds a standard outgoing request packet.
 *
 * Frame structure:
 *  [0]: Command Byte (e.g. 0x40 for Inj Map, 0xDA for Telemetry query)
 *  [1]: Total Packet Length (Header + Payload + Checksum)
 *  [2..N-2]: Payload bytes (arguments, cell offsets, or write data)
 *  [N-1]: Checksum byte (0xFF - Sum)
 *
 * @param cmd Command byte identifier.
 * @param payload Pointer to payload / arguments (can be NULL if payload_len == 0).
 * @param payload_len Number of payload bytes.
 * @param out_packet Output buffer (must hold at least payload_len + 3 bytes).
 * @return size_t Total bytes in constructed packet.
 */
size_t powerfc_build_request(uint8_t cmd, const uint8_t *payload, size_t payload_len, uint8_t *out_packet) {
    uint8_t total_len = (uint8_t)(payload_len + 3); /* cmd + len + payload + checksum */

    out_packet[0] = cmd;
    out_packet[1] = total_len;

    if (payload && payload_len > 0) {
        memcpy(&out_packet[2], payload, payload_len);
    }

    /* Compute checksum over cmd, len, and payload */
    out_packet[total_len - 1] = powerfc_compute_checksum(out_packet, total_len - 1);

    return total_len;
}

/**
 * @brief Builds an 8-bit single cell update packet for live map tuning.
 *
 * Assembly routine at 0x0047e715 in FC-Edit:
 *  Linear index = (row - 1) * 20 + (col - 1)   (0..399)
 *  Frame: [Cmd: 0x31] [0x06] [IndexLow] [IndexHigh] [CellValue] [Checksum]
 *
 * @param row 1-indexed map row (1..20).
 * @param col 1-indexed map column (1..20).
 * @param cell_value 8-bit cell value (e.g. Fuel correction or Ignition deg BTDC).
 * @param out_packet Output buffer (must hold 6 bytes).
 * @return size_t Total packet length (6 bytes).
 */
size_t powerfc_build_cell_write_8bit(uint8_t row, uint8_t col, uint8_t cell_value, uint8_t *out_packet) {
    uint16_t linear_index = (uint16_t)((row - 1) * 20 + (col - 1));

    out_packet[0] = CMD_WRITE_CELL_8BIT;        /* 0x31 ('1') */
    out_packet[1] = 0x06;                       /* Total length = 6 bytes */
    out_packet[2] = (uint8_t)(linear_index & 0xFF);        /* Index Low */
    out_packet[3] = (uint8_t)((linear_index >> 8) & 0xFF); /* Index High */
    out_packet[4] = cell_value;                 /* Cell Value */
    out_packet[5] = powerfc_compute_checksum(out_packet, 5);

    return 6;
}

/**
 * @brief Builds a 16-bit single cell update packet for live Base Map tuning.
 *
 * Assembly routine at 0x0047e8b9 in FC-Edit:
 *  Linear index = (row - 1) * 20 + (col - 1)   (0..399)
 *  Frame: [Cmd: 0x32] [0x07] [IndexLow] [IndexHigh] [ValueLow] [ValueHigh] [Checksum]
 *
 * @param row 1-indexed map row (1..20).
 * @param col 1-indexed map column (1..20).
 * @param cell_value_16 16-bit base fuel value (0.004 ms / LSB).
 * @param out_packet Output buffer (must hold 7 bytes).
 * @return size_t Total packet length (7 bytes).
 */
size_t powerfc_build_cell_write_16bit(uint8_t row, uint8_t col, uint16_t cell_value_16, uint8_t *out_packet) {
    uint16_t linear_index = (uint16_t)((row - 1) * 20 + (col - 1));

    out_packet[0] = CMD_WRITE_CELL_16BIT;       /* 0x32 ('2') */
    out_packet[1] = 0x07;                       /* Total length = 7 bytes */
    out_packet[2] = (uint8_t)(linear_index & 0xFF);        /* Index Low */
    out_packet[3] = (uint8_t)((linear_index >> 8) & 0xFF); /* Index High */
    out_packet[4] = (uint8_t)(cell_value_16 & 0xFF);        /* Value Low */
    out_packet[5] = (uint8_t)((cell_value_16 >> 8) & 0xFF); /* Value High */
    out_packet[6] = powerfc_compute_checksum(out_packet, 6);

    return 7;
}

/**
 * @brief Parses an incoming response packet from the FC-Box.
 *
 * In FC-Edit (assembly at 0x005227b1 - 0x00522e2c):
 *  1. Validates packet header (0x02).
 *  2. Validates length matches buffer.
 *  3. Validates sum-to-0xFF invariant.
 *  4. Checks status byte (Byte 2):
 *     - 0x00: OK / ACK
 *     - 0x01..0x03: Controller Busy / Retry requested
 *     - 0xF2: Hardware interface error
 *  5. Verifies echoed command byte (Byte 3) matches the expected request command.
 *  6. Extracts payload pointer and payload length.
 *
 * @param packet Complete response packet buffer.
 * @param packet_len Total bytes in buffer.
 * @param expected_cmd Original request command byte expected in Byte 3.
 * @param out_payload Pointer assigned to start of payload in packet.
 * @param out_payload_len Output parameter for payload length in bytes.
 * @return PowerFC_Status_t Status code (STATUS_OK if successful).
 */
PowerFC_Status_t powerfc_parse_response(const uint8_t *packet, size_t packet_len,
                                        uint8_t expected_cmd,
                                        const uint8_t **out_payload, size_t *out_payload_len) {
    if (!packet || packet_len < 5) {
        return STATUS_ERROR_INVALID;
    }

    if (!powerfc_verify_packet(packet, packet_len)) {
        return STATUS_ERROR_INVALID;
    }

    PowerFC_Status_t status = (PowerFC_Status_t)packet[2];
    if (status != STATUS_OK) {
        return status;
    }

    /* Verify echoed command matches (FC-Edit 0x0052286c - 0x005228a8) */
    if (packet[3] != expected_cmd) {
        return STATUS_ERROR_INVALID;
    }

    /* Payload begins at offset 4 and extends to packet_len - 2 (excluding checksum) */
    if (out_payload && out_payload_len) {
        *out_payload = &packet[4];
        *out_payload_len = packet_len - 5; /* STX(1) + Len(1) + Status(1) + EchoedCmd(1) + Checksum(1) = 5 */
    }

    return STATUS_OK;
}

/**
 * @brief Telemetry unpacked structure with physical sensor values.
 */
typedef struct {
    uint16_t rpm;           /* Engine RPM */
    float    boost_kg_cm2;  /* Boost pressure (PIM) in kg/cm^2 */
    uint8_t  knock;         /* Current knock sensor level (0-100+) */
    float    inj_duty_pct;  /* Primary injector duty cycle % */
    float    battery_volts; /* Battery voltage in Volts */
    int16_t  water_temp_c;  /* Coolant temperature in Celsius */
    int16_t  air_temp_c;    /* Intake air temperature in Celsius */
    float    throttle_v;    /* Throttle position sensor in Volts (TPS) */
    float    maf_voltage;   /* Airflow meter / MAP sensor voltage */
    uint16_t speed_kph;     /* Vehicle speed in km/h */
} PowerFC_Telemetry_t;

/**
 * @brief Parses a telemetry payload returned by the Power FC Basic/Advanced query.
 *
 * Formulae extracted from FC-Edit ModuleData / frmMain:
 *  - Battery Voltage: Raw * 0.005 V (5 mV/step)
 *  - Water Temp:      Raw - 80 deg C
 *  - Air Temp:        Raw - 80 deg C
 *  - Injector Duty:   Raw * 0.1 %
 *  - TPS Voltage:     Raw * 0.005 V
 */
void powerfc_parse_telemetry(const uint8_t *data_payload, size_t data_len, PowerFC_Telemetry_t *out_telem) {
    if (!data_payload || data_len < 10) return;

    /* RPM: 16-bit Big-Endian value at offset 0 */
    out_telem->rpm = (uint16_t)((data_payload[0] << 8) | data_payload[1]);

    /* Injector Duty: offset 2 (0.1% per LSB) */
    out_telem->inj_duty_pct = (float)data_payload[2] * 0.1f;

    /* Knock level: offset 3 */
    out_telem->knock = data_payload[3];

    /* Coolant Temp: offset 4 (Value - 80 C) */
    out_telem->water_temp_c = (int16_t)data_payload[4] - 80;

    /* Intake Air Temp: offset 5 (Value - 80 C) */
    out_telem->air_temp_c = (int16_t)data_payload[5] - 80;

    /* Battery Voltage: offset 6 (5 mV / LSB) */
    out_telem->battery_volts = (float)data_payload[6] * 0.005f;

    /* Speed: offset 7 (km/h) */
    out_telem->speed_kph = data_payload[7];

    /* Throttle Voltage: offset 8 (5 mV / LSB) */
    out_telem->throttle_v = (float)data_payload[8] * 0.005f;

    /* MAFS / PIM voltage: offset 9 (5 mV / LSB) */
    out_telem->maf_voltage = (float)data_payload[9] * 0.005f;

    /* Boost (scaled from PIM reading) */
    out_telem->boost_kg_cm2 = ((float)data_payload[9] * 0.005f - 1.0f);
}

/* ========================================================================= */
/*                              DEMONSTRATION                                */
/* ========================================================================= */

void print_hex_packet(const char *label, const uint8_t *pkt, size_t len) {
    printf("%-26s (%2zu bytes): ", label, len);
    for (size_t i = 0; i < len; i++) {
        printf("%02X ", pkt[i]);
    }
    printf("\n");
}

int main(void) {
    printf("=================================================================\n");
    printf("  Apexi Power FC / FC-Datalogit Serial Protocol Demonstration   \n");
    printf("=================================================================\n\n");

    /* 1. Build a Read Map Request for Fuel Injection Map (0x40 / '@') */
    uint8_t req_buffer[32];
    size_t req_len = powerfc_build_request(CMD_MAP_INJ, NULL, 0, req_buffer);
    print_hex_packet("Read Inj Map Request", req_buffer, req_len);

    /* Verify Request Checksum property: sum(all bytes) mod 256 == 0xFF */
    uint32_t req_sum = 0;
    for (size_t i = 0; i < req_len; i++) req_sum = (req_sum + req_buffer[i]) & 0xFF;
    printf("  -> Request Sum Check: 0x%02X (Expected: 0xFF) [%s]\n\n",
           req_sum, (req_sum == 0xFF) ? "VALID" : "INVALID");

    /* 2. Build Single Cell Write Packets (FC-Edit 0x0047e715 / 0x0047e8b9) */
    uint8_t cell_8bit_pkt[6];
    powerfc_build_cell_write_8bit(5, 10, 115, cell_8bit_pkt); /* Row 5, Col 10, Val 115 */
    print_hex_packet("8-bit Cell Write (Row 5, Col 10)", cell_8bit_pkt, sizeof(cell_8bit_pkt));

    uint8_t cell_16bit_pkt[7];
    powerfc_build_cell_write_16bit(5, 10, 3250, cell_16bit_pkt); /* Row 5, Col 10, Val 3250 */
    print_hex_packet("16-bit Base Cell (Row 5, Col 10)", cell_16bit_pkt, sizeof(cell_16bit_pkt));
    printf("\n");

    /* 3. Simulate an incoming response from FC-Box with Echoed Command Byte */
    /* Frame: [STX=0x02] [Len=0x09] [Status=0x00] [EchoCmd=0x40] [Data: 4 bytes] [Checksum] */
    uint8_t sim_response[9] = {
        POWERFC_STX_HEADER, /* 0x02 */
        0x09,               /* Total length = 9 bytes */
        STATUS_OK,          /* 0x00 (ACK) */
        CMD_MAP_INJ,        /* 0x40 (Echoed Command Byte) */
        0x64, 0x65, 0x66, 0x67, /* Payload data */
        0x00                /* Checksum placeholder */
    };
    sim_response[8] = powerfc_compute_checksum(sim_response, 8);
    print_hex_packet("Simulated FC-Box Response", sim_response, sizeof(sim_response));

    const uint8_t *extracted_payload = NULL;
    size_t extracted_payload_len = 0;
    PowerFC_Status_t res = powerfc_parse_response(sim_response, sizeof(sim_response),
                                                  CMD_MAP_INJ,
                                                  &extracted_payload, &extracted_payload_len);

    printf("  -> Response Parse Result: %s (Payload length: %zu bytes)\n\n",
           (res == STATUS_OK) ? "SUCCESS / ACK" : "ERROR", extracted_payload_len);

    /* 4. Demonstrate Telemetry Channel Parsing */
    uint8_t sample_telem_raw[16] = {
        0x13, 0x88,  /* RPM: 5000 */
        0x1E,        /* InjDuty: 30 (3.0%) */
        0x04,        /* Knock: 4 */
        0xA5,        /* WaterTemp: 165 - 80 = 85 deg C */
        0x78,        /* AirTemp: 120 - 80 = 40 deg C */
        0x8C,        /* BatV: 140 * 0.005 = 14.0 V (offset scaled) */
        0x50,        /* Speed: 80 km/h */
        0x80,        /* TPS V: 128 * 0.005 = 0.64 V */
        0xFA,        /* PIM / MAF: 250 * 0.005 = 1.25 V */
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00
    };

    PowerFC_Telemetry_t telem;
    powerfc_parse_telemetry(sample_telem_raw, sizeof(sample_telem_raw), &telem);

    printf("Telemetry Unpack Example:\n");
    printf("  - RPM:             %u RPM\n", telem.rpm);
    printf("  - Injector Duty:   %.1f %%\n", telem.inj_duty_pct);
    printf("  - Knock Sensor:    %u\n", telem.knock);
    printf("  - Coolant Temp:    %d deg C\n", telem.water_temp_c);
    printf("  - Intake Air Temp: %d deg C\n", telem.air_temp_c);
    printf("  - Vehicle Speed:   %u km/h\n", telem.speed_kph);

    return 0;
}
