import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { RotateCw } from 'lucide-react';
import { Dialog, Button } from '../../common';
import '../Dialogs.css';

/** How the OS reports a port is attached (see `get_serial_ports_detailed`). */
export type PortKind = 'usb' | 'bluetooth' | 'pci' | 'unknown';

/** Transport metadata for one port, keyed by port name. */
export interface PortDetail {
  kind: PortKind;
  manufacturer?: string | null;
  product?: string | null;
}

export type ConnectionModeType = 'Serial' | 'Tcp' | 'AlphaGhost';

export interface AlphaGhostAdapterInfo {
  kind: 'open_port2' | 'kkl' | 'tcp' | 'native_sim';
  device: string;
  label: string;
}

export interface AlphaGhostConnectParams {
  adapter: AlphaGhostAdapterInfo;
  targetHint: string | null;
}

/** Text shown for a port in the picker. The option's value stays the bare
 *  port name so callers keep receiving exactly what they expect. */
export function portOptionLabel(port: string, detail?: PortDetail): string {
  if (detail?.kind === 'bluetooth') return `${port} — Bluetooth`;
  if (detail?.product) return `${port} — ${detail.product}`;
  return port;
}

interface DialogProps {
  isOpen: boolean;
  onClose: () => void;
}

interface ConnectionDialogProps extends DialogProps {
  ports: string[];
  /** Optional per-port transport, for labelling Bluetooth and USB adapters.
   *  Absent or incomplete entries simply show the bare port name. */
  portDetails?: Record<string, PortDetail>;
  selectedPort: string;
  baudRate: number;
  timeoutMs: number;
  // Connection type and TCP settings
  connectionType?: ConnectionModeType;
  onConnectionTypeChange?: (type: ConnectionModeType) => void;
  tcpHost?: string;
  onTcpHostChange?: (host: string) => void;
  tcpPort?: number;
  onTcpPortChange?: (port: number) => void;

  /** Experimental native alphaGhost K-line transport gate (from Settings). */
  alphaGhostNativeEnabled?: boolean;
  onConnectAlphaGhost?: (params: AlphaGhostConnectParams) => void;

  connected: boolean;
  connecting: boolean;
  onPortChange: (port: string) => void;
  onBaudChange: (baud: number) => void;
  onTimeoutChange: (timeoutMs: number) => void;
  onConnect: () => void;
  onDisconnect: () => void;
  onRefreshPorts: () => void;
  statusMessage?: string;
  iniDefaults?: {
    default_baud_rate: number;
    timeout_ms: number;
    inter_write_delay: number;
    delay_after_port_open: number;
    message_envelope_format?: string | null;
    page_activation_delay: number;
  };
  onApplyIniDefaults?: () => void;
  runtimePacketMode?: 'Auto'|'ForceBurst'|'ForceOCH'|'Disabled';
  onRuntimePacketModeChange?: (mode: 'Auto'|'ForceBurst'|'ForceOCH'|'Disabled') => void;
  autoConnectEnabled?: boolean;
  rememberedPort?: string | null;
  connectionPhase?: string;
}

export function ConnectionDialog({
  isOpen,
  onClose,
  ports,
  portDetails,
  selectedPort,
  baudRate,
  timeoutMs,
  connectionType = 'Serial', // Default to Serial if not provided
  onConnectionTypeChange,
  tcpHost = '127.0.0.1',
  onTcpHostChange,
  tcpPort = 29001,
  onTcpPortChange,
  alphaGhostNativeEnabled = false,
  onConnectAlphaGhost,
  connected,
  connecting,
  onPortChange,
  onBaudChange,
  onTimeoutChange,
  onConnect,
  onDisconnect,
  onRefreshPorts,
  statusMessage,
  iniDefaults,
  onApplyIniDefaults,
  runtimePacketMode,
  onRuntimePacketModeChange,
  autoConnectEnabled,
  rememberedPort,
  connectionPhase,
}: ConnectionDialogProps) {
  // Track previous connected state to detect connection transitions
  const prevConnectedRef = useRef<boolean>(connected);

  // alphaGhost K-line adapter + target + battery voltage state
  const [agAdapters, setAgAdapters] = useState<AlphaGhostAdapterInfo[]>([]);
  const [agLoadingAdapters, setAgLoadingAdapters] = useState(false);
  const [selectedAgDevice, setSelectedAgDevice] = useState<string>('');
  const [agTargetHint, setAgTargetHint] = useState<string>('auto');
  const [agVoltage, setAgVoltage] = useState<number | null>(null);
  const [agVoltageLoading, setAgVoltageLoading] = useState(false);
  const [agVoltageError, setAgVoltageError] = useState<string | null>(null);

  const selectedAgAdapter = agAdapters.find((a) => a.device === selectedAgDevice) ?? null;

  const refreshAgAdapters = useCallback(async () => {
    setAgLoadingAdapters(true);
    try {
      const list = await invoke<AlphaGhostAdapterInfo[]>('list_alphaghost_adapters');
      const items = Array.isArray(list) ? list : [];
      setAgAdapters(items);
      setSelectedAgDevice((prev) => {
        if (prev && items.some((a) => a.device === prev)) return prev;
        return items[0]?.device ?? '';
      });
    } catch {
      setAgAdapters([]);
    } finally {
      setAgLoadingAdapters(false);
    }
  }, []);

  const probeVoltage = useCallback(async (adapter: AlphaGhostAdapterInfo | null) => {
    if (!adapter || adapter.kind !== 'open_port2') {
      setAgVoltage(null);
      setAgVoltageError(null);
      return;
    }
    setAgVoltageLoading(true);
    setAgVoltageError(null);
    try {
      const v = await invoke<number | null>('probe_alphaghost_voltage', {
        transport: {
          kind: 'open_port2',
          device: adapter.device,
          auto_reconnect: true,
        },
      });
      setAgVoltage(typeof v === 'number' ? v : null);
    } catch (err) {
      setAgVoltage(null);
      setAgVoltageError(String(err));
    } finally {
      setAgVoltageLoading(false);
    }
  }, []);

  // Auto-close only after a successful connect while the dialog is open.
  // Leave it open on failure so the user can retry / adjust settings.
  useEffect(() => {
    if (!isOpen) {
      prevConnectedRef.current = connected;
      return;
    }
    if (connected && !prevConnectedRef.current) {
      onClose();
    }
    prevConnectedRef.current = connected;
  }, [connected, isOpen, onClose]);

  useEffect(() => {
    if (!isOpen || !alphaGhostNativeEnabled || connectionType !== 'AlphaGhost') return;
    void refreshAgAdapters();
  }, [isOpen, alphaGhostNativeEnabled, connectionType, refreshAgAdapters]);

  useEffect(() => {
    if (!isOpen || !alphaGhostNativeEnabled || connectionType !== 'AlphaGhost') return;
    void probeVoltage(selectedAgAdapter);
  }, [isOpen, alphaGhostNativeEnabled, connectionType, selectedAgAdapter, probeVoltage]);

  // If setting was disabled while AlphaGhost mode was active, return to Serial.
  useEffect(() => {
    if (!alphaGhostNativeEnabled && connectionType === 'AlphaGhost') {
      onConnectionTypeChange?.('Serial');
    }
  }, [alphaGhostNativeEnabled, connectionType, onConnectionTypeChange]);

  const handlePrimaryConnect = () => {
    if (connectionType === 'AlphaGhost') {
      if (selectedAgAdapter) {
        onConnectAlphaGhost?.({
          adapter: selectedAgAdapter,
          targetHint: agTargetHint === 'auto' ? null : agTargetHint,
        });
      }
      return;
    }
    onConnect();
  };

  const connectDisabled =
    connecting ||
    (connectionType === 'AlphaGhost'
      ? !selectedAgAdapter
      : connectionType === 'Tcp'
        ? !tcpHost.trim()
        : !selectedPort);

  return (
    <Dialog
      open={isOpen}
      onClose={onClose}
      title="ECU Connection"
      size="md"
      closeOnBackdrop={!connecting}
    >
      <Dialog.Body>
          <div className="dialog-form-group">
            <label>Connection Mode</label>
            <div className="dialog-row radio-group" style={{ display: 'flex', gap: '15px', alignItems: 'center', marginBottom: '10px', flexWrap: 'wrap' }}>
                <label className="radio-label" style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: connected ? 'default' : 'pointer' }}>
                  <input
                    type="radio"
                    checked={connectionType === 'Serial'}
                    onChange={() => onConnectionTypeChange?.('Serial')}
                    disabled={connected}
                  />
                  <span>Serial / USB</span>
                </label>
                <label className="radio-label" style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: connected ? 'default' : 'pointer' }}>
                  <input
                    type="radio"
                    checked={connectionType === 'Tcp'}
                    onChange={() => onConnectionTypeChange?.('Tcp')}
                    disabled={connected}
                  />
                  <span>TCP / WiFi</span>
                </label>
                {alphaGhostNativeEnabled && (
                  <label className="radio-label" style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: connected ? 'default' : 'pointer' }}>
                    <input
                      type="radio"
                      checked={connectionType === 'AlphaGhost'}
                      onChange={() => onConnectionTypeChange?.('AlphaGhost')}
                      disabled={connected}
                    />
                    <span>alphaGhost K-line</span>
                  </label>
                )}
            </div>
          </div>

          {connectionType === 'Serial' ? (
            <>
              <div className="dialog-form-group">
                <label>Serial Port</label>
                <div className="dialog-port-row">
                  <select
                    value={selectedPort}
                    onChange={(e) => onPortChange(e.target.value)}
                    disabled={connected}
                  >
                    {ports.length === 0 ? (
                      <option value="">No ports found</option>
                    ) : (
                      ports.map((port) => (
                        <option key={port} value={port}>
                          {portOptionLabel(port, portDetails?.[port])}
                        </option>
                      ))
                    )}
                  </select>
                  <button onClick={onRefreshPorts} disabled={connected}>
                    <RotateCw size={14} /> Refresh
                  </button>
                </div>
                {portDetails?.[selectedPort]?.kind === 'bluetooth' && !connected && (
                  <p className="field-help">
                    The OS reports this as a Bluetooth serial port. It must be
                    paired with this computer first, and its latency is higher
                    and less steady than USB.
                  </p>
                )}
                {rememberedPort && (
                  <p className="field-help">
                    Last successful port: <code>{rememberedPort}</code>
                    {autoConnectEnabled && !connected
                      ? ' — auto-connect is enabled in Settings'
                      : ''}
                  </p>
                )}
              </div>

              <div className="dialog-form-group">
                <label>Baud Rate</label>
                <select
                  value={baudRate}
                  onChange={(e) => onBaudChange(Number(e.target.value))}
                  disabled={connected}
                >
                  <option value={115200}>115200</option>
                  <option value={57600}>57600</option>
                  <option value={38400}>38400</option>
                  <option value={19200}>19200</option>
                  <option value={9600}>9600</option>
                </select>
              </div>
            </>
          ) : connectionType === 'AlphaGhost' ? (
            <>
              <div className="dialog-form-group">
                <label htmlFor="alphaghost-adapter-select">K-line Adapter</label>
                <div className="dialog-port-row">
                  <select
                    id="alphaghost-adapter-select"
                    value={selectedAgDevice}
                    onChange={(e) => setSelectedAgDevice(e.target.value)}
                    disabled={connected || agLoadingAdapters}
                  >
                    {agAdapters.length === 0 ? (
                      <option value="">No OpenPort 2.0 or KKL adapters found</option>
                    ) : (
                      agAdapters.map((adapter) => (
                        <option key={`${adapter.kind}:${adapter.device}`} value={adapter.device}>
                          {adapter.label}
                        </option>
                      ))
                    )}
                  </select>
                  <button
                    type="button"
                    onClick={() => void refreshAgAdapters()}
                    disabled={connected || agLoadingAdapters}
                  >
                    <RotateCw size={14} /> Refresh
                  </button>
                </div>
              </div>

              <div className="dialog-form-group">
                <label htmlFor="alphaghost-target-select">Target ECU</label>
                <select
                  id="alphaghost-target-select"
                  value={agTargetHint}
                  onChange={(e) => setAgTargetHint(e.target.value)}
                  disabled={connected}
                >
                  <option value="auto">Auto</option>
                  <option value="sh7055">SH7055</option>
                  <option value="sh7052_eclipse">SH7052</option>
                  <option value="mitsu_h8539">H8/539F</option>
                  <option value="simk41">SIMK41</option>
                </select>
              </div>

              {selectedAgAdapter?.kind === 'open_port2' && (
                <div className="dialog-form-group">
                  <label>OpenPort 2.0 Battery Voltage</label>
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                    {agVoltageLoading ? (
                      <span className="field-help">Reading battery voltage…</span>
                    ) : agVoltage !== null ? (
                      agVoltage < 11.0 ? (
                        <span style={{ color: 'var(--error, #ef4444)', fontWeight: 600 }}>
                          NO 12 V ({agVoltage.toFixed(1)} V — Save Tune requires ≥ 11.0 V)
                        </span>
                      ) : (
                        <span style={{ color: 'var(--success, #22c55e)', fontWeight: 600 }}>
                          {agVoltage.toFixed(1)} V
                        </span>
                      )
                    ) : (
                      <span className="field-help">
                        {agVoltageError ? `Voltage read failed: ${agVoltageError}` : 'Voltage unavailable'}
                      </span>
                    )}
                    <button
                      type="button"
                      onClick={() => void probeVoltage(selectedAgAdapter)}
                      disabled={agVoltageLoading || connecting}
                    >
                      Check Vbatt
                    </button>
                  </div>
                </div>
              )}

              {selectedAgAdapter?.kind === 'kkl' && (
                <div className="dialog-warning" style={{ marginBottom: 12 }}>
                  KKL serial adapters cannot perform <strong>Save Tune</strong> (persistent ECU storage requires Tactrix OpenPort 2.0).
                </div>
              )}
            </>
          ) : (
            <>
              <div className="dialog-form-group">
                <label>Preset</label>
                <div style={{ display: 'flex', gap: '8px', marginBottom: '8px', flexWrap: 'wrap' }}>
                  <button
                    type="button"
                    style={{ fontSize: '0.8rem', padding: '4px 10px', background: 'rgba(0,229,255,0.15)', border: '1px solid rgba(0,229,255,0.4)', color: '#00e5ff', borderRadius: '4px', cursor: connected ? 'default' : 'pointer' }}
                    onClick={() => {
                      onTcpHostChange?.('192.168.4.1');
                      onTcpPortChange?.(29001);
                    }}
                    disabled={connected}
                  >
                    AlphaDash WiFi Bridge (192.168.4.1)
                  </button>
                  <button
                    type="button"
                    style={{ fontSize: '0.8rem', padding: '4px 10px', background: 'rgba(255,255,255,0.08)', border: '1px solid rgba(255,255,255,0.2)', color: '#fff', borderRadius: '4px', cursor: connected ? 'default' : 'pointer' }}
                    onClick={() => {
                      onTcpHostChange?.('127.0.0.1');
                      onTcpPortChange?.(29001);
                    }}
                    disabled={connected}
                  >
                    Local Simulator (127.0.0.1)
                  </button>
                </div>
              </div>
              <div className="dialog-form-group">
                <label>Host Address</label>
                <input
                  type="text"
                  className="dialog-input"
                  style={{ width: '100%', padding: '8px', background: 'rgba(0,0,0,0.2)', border: '1px solid rgba(255,255,255,0.1)', color: 'white', borderRadius: '4px' }}
                  value={tcpHost}
                  onChange={(e) => onTcpHostChange?.(e.target.value)}
                  disabled={connected}
                  placeholder="192.168.4.1"
                />
              </div>
              <div className="dialog-form-group">
                <label>TCP Port</label>
                <input
                  type="number"
                  className="dialog-input"
                  style={{ width: '100%', padding: '8px', background: 'rgba(0,0,0,0.2)', border: '1px solid rgba(255,255,255,0.1)', color: 'white', borderRadius: '4px' }}
                  value={tcpPort}
                  onChange={(e) => onTcpPortChange?.(Number(e.target.value))}
                  disabled={connected}
                  placeholder="29001"
                />
                <p className="field-help" style={{ marginTop: '6px' }}>
                  For AlphaDash: join the <code>AlphaDash-XXXX</code> WiFi network and connect to <code>192.168.4.1:29001</code>.
                </p>
              </div>
            </>
          )}

          {connectionType !== 'AlphaGhost' && (
            <>
              <div className="dialog-form-group">
                <label>Timeout</label>
                <select
                  value={timeoutMs}
                  onChange={(e) => onTimeoutChange(Number(e.target.value))}
                  disabled={connected}
                >
                  <option value={1000}>1000 ms</option>
                  <option value={2000}>2000 ms</option>
                  <option value={3000}>3000 ms</option>
                  <option value={5000}>5000 ms</option>
                </select>
              </div>

              <div className="dialog-form-group">
                <label>Runtime Packet Mode</label>
                <select
                  value={runtimePacketMode}
                  onChange={(e) => onRuntimePacketModeChange && onRuntimePacketModeChange(e.target.value as any)}
                  disabled={connected}
                >
                  <option value={'Auto'}>Auto (recommended)</option>
                  <option value={'ForceBurst'}>Force Burst</option>
                  <option value={'ForceOCH'}>Force OCH</option>
                  <option value={'Disabled'}>Disabled (use Burst)</option>
                </select>
                <div className="field-help">Per-connection override for runtime packet selection</div>
                <div className="field-help">OCH (On-Controller Block Read): use INI-defined block reads when supported by the ECU (configured via <code>ochGetCommand</code> / <code>ochBlockSize</code>).</div>
              </div>

              {/* INI defaults display */}
              {iniDefaults && (
                <div className="dialog-form-group ini-defaults">
                  <label>INI Defaults</label>
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                    <div><strong>Baud:</strong> {iniDefaults.default_baud_rate}</div>
                    <div><strong>Timeout:</strong> {iniDefaults.timeout_ms} ms</div>
                    <div><strong>interWriteDelay:</strong> {iniDefaults.inter_write_delay} ms</div>
                    <div><strong>Delay after port open:</strong> {iniDefaults.delay_after_port_open} ms</div>
                    <button className="primary-btn" style={{ marginTop: '8px' }} onClick={() => onApplyIniDefaults && onApplyIniDefaults()} disabled={connected === true ? false : false}>
                      Apply INI defaults
                    </button>
                  </div>
                </div>
              )}
            </>
          )}

          <div className="dialog-status">
            <span className={`status-indicator ${connected ? 'connected' : 'disconnected'}`} />
            {statusMessage
              ? statusMessage
              : connected
                ? 'Connected'
                : connecting
                  ? 'Connecting...'
                  : connectionPhase === 'auto-connect-waiting'
                    ? `Waiting for ${rememberedPort ?? 'ECU'}…`
                    : connectionPhase === 'auto-connect'
                      ? `Auto-connecting${rememberedPort ? ` to ${rememberedPort}` : ''}…`
                      : 'Disconnected'}
          </div>
      </Dialog.Body>

      <Dialog.Footer>
        <Button variant="secondary" onClick={onClose}>Close</Button>
        {connected ? (
          <Button variant="danger" onClick={onDisconnect}>
            Disconnect
          </Button>
        ) : (
          <Button
            variant="primary"
            onClick={handlePrimaryConnect}
            disabled={connectDisabled}
          >
            {connecting ? 'Connecting...' : 'Connect'}
          </Button>
        )}
      </Dialog.Footer>
    </Dialog>
  );
}
