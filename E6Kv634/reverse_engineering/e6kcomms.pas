{ ============================================================================ }
{ HALTECH E6K COMMUNICATIONS DRIVER UNIT (Borland Pascal 7.0 Reconstruction)  }
{ Reverse engineered from E6Kv634.exe (Segment 15 / paragraph 0x4778)         }
{ Copyright (c) 1988-2000 INVENT Engineering / Haltech                        }
{ Reconstructed for LibreTune / AlphaTune open-source ECU tuning suite        }
{ ============================================================================ }

Unit E6KComms;

Interface

Uses Crt, Dos;

Const
  { Protocol Framing Constants }
  E6K_ATTENTION     = $FF;  { 255: Attention / Sync packet initiator }
  E6K_ACK           = $FE;  { 254: Step-and-wait per-byte acknowledgment }
  
  { Baud Rate Constant Codes (checked in FUNC 0x006c) }
  BAUD_38400        = $9600; { Divisor 3  }
  BAUD_19200        = $4B00; { Divisor 6 (Default) }
  BAUD_9600         = $2580; { Divisor 12 }
  BAUD_4800         = $12C0; { Divisor 24 }
  BAUD_2400         = $0960; { Divisor 48 }
  BAUD_1200         = $04B0; { Divisor 96 }

Type
  { Object definition matching Segment 15 VMT and record layout }
  PE6KDriver = ^TE6KDriver;
  TE6KDriver = Object
    BaudRate        : Word;       { Offset +$00: e.g. $4B00 (19200) }
    BasePortHigh    : Word;       { Offset +$02: $0300 (COM1) or $0200 (COM2) }
    MapDataPtr      : Pointer;    { Offset +$04: Pointer to local table RAM buffer }
    Flags           : Byte;       { Offset +$08: Status flags }
    WriteCmd        : Byte;       { Offset +$09: Write opcode for current active map }
    DlogCmd         : Byte;       { Offset +$0A: Datalog trigger opcode }
    DriverVMT       : Pointer;    { Offset +$0B: Low-level driver dispatch pointer }
    MapCellCount    : Word;       { Offset +$0D: Number of bars/cells in active map }
    MinRawValue     : Word;       { Offset +$0F: Minimum raw calibration value }
    EcuMemoryAddr   : Word;       { Offset +$11: 16-bit address on ECU memory map }
    ErrorCode       : Word;       { Offset +$15: Error code register }
    Online          : Boolean;    { Offset +$17: Connection active status }

    { Methods reconstructed from Segment 15 }
    Constructor Init(ABaudRate: Word; APortNum: Byte);
    Destructor  Done;

    Procedure   InitUART;
    Procedure   TxByte(B: Byte);
    Function    RxByte(Var B: Byte): Boolean;
    Function    WaitAck: Boolean;
    Function    Ping: Boolean;
    Function    Interrogate(Var Buffer; MaxLen: Word): Word;

    Procedure   SendCommand(Cmd: Byte);
    Procedure   ExecCommandDelay(Cmd: Byte);
    Function    ReadSingleParam(Cmd: Byte; Var ResVal: Byte): Boolean;

    Function    ReadMap(ReadCmd: Byte; TotalBytes: Word): Boolean;
    Function    WriteCell(AWriteCmd: Byte; Addr: Word; Val: Byte): Boolean;

    Procedure   DlogStart(ACmd: Byte);
    Function    DlogReadByte(Var B: Byte): Boolean;

    Procedure   SetOffline;
    Function    IsOnline: Boolean;
  End;

Implementation

{ ---------------------------------------------------------------------------- }
{ FUNC 0x0001: Driver_Create                                                   }
{ ---------------------------------------------------------------------------- }
Constructor TE6KDriver.Init(ABaudRate: Word; APortNum: Byte);
Begin
  BaudRate      := ABaudRate;
  Online        := False;
  MapDataPtr    := Nil;
  MapCellCount  := 0;
  MinRawValue   := 0;
  EcuMemoryAddr := 0;
  ErrorCode     := 0;

  { Initialize hardware UART }
  InitUART;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x0711: Driver_Destroy                                                  }
{ ---------------------------------------------------------------------------- }
Destructor TE6KDriver.Done;
Begin
  SetOffline;
  If MapDataPtr <> Nil Then
    FreeMem(MapDataPtr, MapCellCount);
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x006c: Init_UART                                                       }
{ Configures 8250/16550 Line Control Register to 8N1 and sets Baud Divisor     }
{ ---------------------------------------------------------------------------- }
Procedure TE6KDriver.InitUART;
Var
  PortBase : Word;
  Divisor  : Byte;
Begin
  { Select COM1 (0x0300) or COM2 (0x0200) }
  If BasePortHigh = 0 Then
    BasePortHigh := $0300; { COM1 }

  PortBase := BasePortHigh + $F8; { 0x3F8 or 0x2F8 }

  { Step 1: Enable DLAB (Divisor Latch Access Bit) in Line Control Register (0x3FB) }
  { LCR value 0x83 = 8 bits, 1 stop bit, no parity, DLAB=1 }
  Port[BasePortHigh + $FB] := $83;

  { Step 2: Clear Divisor Latch MSB (0x3F9) }
  Port[BasePortHigh + $F9] := $00;

  { Step 3: Write Divisor Latch LSB based on BaudRate }
  Case BaudRate Of
    BAUD_38400: Divisor := $03;
    BAUD_19200: Divisor := $06; { Default }
    BAUD_9600 : Divisor := $0C;
    BAUD_4800 : Divisor := $18;
    BAUD_2400 : Divisor := $30;
    BAUD_1200 : Divisor := $60;
  Else
    Divisor := $06; { Fallback to 19200 }
  End;
  Port[BasePortHigh + $F8] := Divisor;

  { Step 4: Clear DLAB, set 8N1 (LCR value 0x03) }
  Port[BasePortHigh + $FB] := $03;

  { Step 5: Disable UART interrupts for polled mode (IER value 0x00) }
  Port[BasePortHigh + $F9] := $00;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x0165: TX_Byte                                                         }
{ Polls Line Status Register (LSR & 0x20) and writes byte to transmitter       }
{ ---------------------------------------------------------------------------- }
Procedure TE6KDriver.TxByte(B: Byte);
Begin
  { Wait for Transmitter Holding Register Empty (THRE = bit 5) }
  While (Port[BasePortHigh + $FD] And $20) <> $20 Do
  Begin
    { Busy wait loop }
  End;

  { Write byte to UART data port }
  Port[BasePortHigh + $F8] := B;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x01a4: RX_Byte                                                         }
{ Polls Line Status Register (LSR & 0x01) with a 1,000 ms timeout counter       }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.RxByte(Var B: Byte): Boolean;
Var
  TimeoutCounter : Word;
Begin
  B := 0;
  TimeoutCounter := 0;

  Repeat
    { Check Data Ready (DR = bit 0) in LSR (0x3FD) }
    If (Port[BasePortHigh + $FD] And $01) = $01 Then
    Begin
      { Data ready: read incoming byte from data port (0x3F8) }
      B := Port[BasePortHigh + $F8];
      RxByte := True;
      Exit;
    End;

    Delay(1); { 1 ms delay }
    Inc(TimeoutCounter);
  Until TimeoutCounter > 1000; { 1000ms timeout }

  RxByte := False; { Timed out }
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x022d: Wait_Ack                                                        }
{ Reads single byte and verifies it equals ACK (0xFE)                          }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.WaitAck: Boolean;
Var
  IncomingByte : Byte;
Begin
  If RxByte(IncomingByte) Then
    WaitAck := (IncomingByte = E6K_ACK)
  Else
    WaitAck := False;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x0293: Ping_ECU                                                        }
{ Handshake check: Host -> 0xFF, ECU -> 0xFE, Host -> 0xFF                     }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.Ping: Boolean;
Begin
  TxByte(E6K_ATTENTION); { Send 0xFF }
  If WaitAck Then        { Wait for 0xFE }
  Begin
    TxByte(E6K_ATTENTION); { Send confirmation 0xFF }
    Online := True;
    Ping := True;
  End
  Else
  Begin
    Online := False;
    Ping := False;
  End;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x02d4: Interrogate_ECU                                                 }
{ Queries firmware version and ECU serial number                               }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.Interrogate(Var Buffer; MaxLen: Word): Word;
Var
  BytesRead : Word;
  BytePtr   : ^Byte;
  InByte    : Byte;
Begin
  TxByte(E6K_ATTENTION);
  If Not WaitAck Then
  Begin
    Interrogate := 0;
    Exit;
  End;

  BytesRead := 0;
  BytePtr   := @Buffer;

  While BytesRead < MaxLen Do
  Begin
    TxByte(E6K_ACK); { Host requests next interrogation byte }
    If Not RxByte(InByte) Then
      Break;
    BytePtr^ := InByte;
    Inc(BytePtr);
    Inc(BytesRead);
  End;

  TxByte(E6K_ATTENTION);
  Online := True;
  Interrogate := BytesRead;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x058e: Send_Command                                                    }
{ Protocol: Host -> 0xFF, ECU -> 0xFE, Host -> Command, ECU -> 0xFE           }
{ ---------------------------------------------------------------------------- }
Procedure TE6KDriver.SendCommand(Cmd: Byte);
Begin
  TxByte(E6K_ATTENTION);
  WaitAck;
  TxByte(Cmd);
  WaitAck;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x06ab: Exec_Command_Delay                                              }
{ Protocol: Host -> 0xFF, ECU -> 0xFE, Host -> Command, Delay 50ms, ECU -> 0xFE}
{ ---------------------------------------------------------------------------- }
Procedure TE6KDriver.ExecCommandDelay(Cmd: Byte);
Begin
  TxByte(E6K_ATTENTION);
  WaitAck;
  TxByte(Cmd);
  Delay(50);
  WaitAck;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x0625: Read_Single_Param                                               }
{ Protocol: 0xFF -> 0xFE -> Cmd -> 50ms delay -> Read Byte -> 0xFE -> 0xFE     }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.ReadSingleParam(Cmd: Byte; Var ResVal: Byte): Boolean;
Begin
  TxByte(E6K_ATTENTION);
  If Not WaitAck Then
  Begin
    ReadSingleParam := False;
    Exit;
  End;

  TxByte(Cmd);
  Delay(50);

  If Not RxByte(ResVal) Then
  Begin
    ReadSingleParam := False;
    Exit;
  End;

  TxByte(E6K_ACK); { Host ACKs received value }
  ReadSingleParam := WaitAck;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x09bb: Read_Map                                                        }
{ Downloads entire map table from ECU with step-and-wait byte ACK              }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.ReadMap(ReadCmd: Byte; TotalBytes: Word): Boolean;
Var
  I          : Word;
  DestPtr    : ^Byte;
  InByte     : Byte;
Begin
  SendCommand(ReadCmd);

  DestPtr := MapDataPtr;
  For I := 1 To TotalBytes Do
  Begin
    { Read 1 byte via FUNC 0x05df }
    If Not RxByte(InByte) Then
    Begin
      ReadMap := False;
      Exit;
    End;

    TxByte(E6K_ACK); { Host ACKs each received byte }

    If DestPtr <> Nil Then
    Begin
      DestPtr^ := InByte;
      Inc(DestPtr);
    End;
  End;

  { Wait for final completion ACK from ECU }
  ReadMap := WaitAck;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x035d: Write_Cell                                                      }
{ Writes 1 byte to 16-bit address on ECU                                       }
{ Protocol:                                                                    }
{   Host -> 0xFF                                                               }
{   ECU  -> 0xFE                                                               }
{   Host -> WriteCmd                                                           }
{   ECU  -> 0xFE                                                               }
{   Host -> AddrMSB                                                            }
{   ECU  -> 0xFE                                                               }
{   Host -> AddrLSB                                                            }
{   ECU  -> 0xFE                                                               }
{   Host -> Val                                                                }
{   Delay 20ms                                                                 }
{   ECU  -> 0xFE                                                               }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.WriteCell(AWriteCmd: Byte; Addr: Word; Val: Byte): Boolean;
Begin
  TxByte(E6K_ATTENTION);
  If Not WaitAck Then
  Begin
    WriteCell := False;
    Exit;
  End;

  TxByte(AWriteCmd);
  If Not WaitAck Then
  Begin
    WriteCell := False;
    Exit;
  End;

  { Address MSB }
  TxByte(Hi(Addr));
  If Not WaitAck Then
  Begin
    WriteCell := False;
    Exit;
  End;

  { Address LSB }
  TxByte(Lo(Addr));
  If Not WaitAck Then
  Begin
    WriteCell := False;
    Exit;
  End;

  { Value byte }
  TxByte(Val);
  Delay(20); { 20ms settle delay }

  { Final confirmation ACK }
  WriteCell := WaitAck;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x053c: Dlog_Start                                                      }
{ Starts realtime telemetry stream                                             }
{ ---------------------------------------------------------------------------- }
Procedure TE6KDriver.DlogStart(ACmd: Byte);
Begin
  TxByte(E6K_ATTENTION);
  WaitAck;
  TxByte(ACmd);
  WaitAck;
End;

{ ---------------------------------------------------------------------------- }
{ FUNC 0x05df: Dlog_Read_Byte                                                  }
{ Reads 1 datalog byte and immediately ACKs it back to ECU                     }
{ ---------------------------------------------------------------------------- }
Function TE6KDriver.DlogReadByte(Var B: Byte): Boolean;
Begin
  If RxByte(B) Then
  Begin
    TxByte(E6K_ACK); { Send 0xFE ACK immediately so ECU sends next telemetry byte }
    DlogReadByte := True;
  End
  Else
    DlogReadByte := False;
End;

Procedure TE6KDriver.SetOffline;
Begin
  Online := False;
End;

Function TE6KDriver.IsOnline: Boolean;
Begin
  IsOnline := Online;
End;

End.
