import { useState } from 'react';
import { AlertTriangle, Loader2 } from 'lucide-react';
import { Button, Dialog } from '../common';
import '../tuner-ui/Dialogs.css';

export interface AlphaGhostTuneRevertModalProps {
  open: boolean;
  ecuCrc: number;
  localCrc: number;
  onResolve: (resendLocal: boolean) => Promise<void>;
  onClose: () => void;
}

function formatCrc(crc: number): string {
  return `0x${(crc >>> 0).toString(16).toUpperCase().padStart(8, '0')}`;
}

export function AlphaGhostTuneRevertModal({
  open,
  ecuCrc,
  localCrc,
  onResolve,
  onClose,
}: AlphaGhostTuneRevertModalProps) {
  const [resolving, setResolving] = useState<'resend' | 'ecu' | null>(null);
  const [error, setError] = useState<string | null>(null);

  const handleChoice = async (resendLocal: boolean) => {
    if (resolving) return;
    setResolving(resendLocal ? 'resend' : 'ecu');
    setError(null);
    try {
      await onResolve(resendLocal);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setResolving(null);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={() => {
        if (!resolving) onClose();
      }}
      title="ECU Tune Changed During Reconnect"
      size="md"
      closeOnBackdrop={!resolving}
      closeOnEscape={!resolving}
    >
      <Dialog.Body>
        <div className="dialog-warning" style={{ display: 'flex', alignItems: 'flex-start', gap: 10, marginBottom: 12 }}>
          <AlertTriangle size={18} style={{ flexShrink: 0, marginTop: 2 }} />
          <div>
            <strong>ECU RAM does not match your unsaved local tune</strong>
            <p style={{ margin: '6px 0 0' }}>
              The ECU likely power-cycled or reset while disconnected, reverting RAM to stored calibration.
            </p>
          </div>
        </div>

        <div className="dialog-info" style={{ marginBottom: 12 }}>
          <div><strong>ECU RAM CRC:</strong> <code>{formatCrc(ecuCrc)}</code></div>
          <div><strong>Local Tune CRC:</strong> <code>{formatCrc(localCrc)}</code></div>
        </div>

        {error && (
          <div className="dialog-error" style={{ marginBottom: 10 }}>
            {error}
          </div>
        )}

        {resolving && (
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }} role="status">
            <Loader2 size={16} className="spin" />
            <span>
              {resolving === 'resend'
                ? 'Sending your tune changes back to ECU…'
                : 'Loading tune from ECU…'}
            </span>
          </div>
        )}
      </Dialog.Body>

      <Dialog.Footer>
        <Button
          variant="secondary"
          onClick={() => void handleChoice(false)}
          disabled={resolving !== null}
        >
          Use the ECU's tune
        </Button>
        <Button
          variant="primary"
          onClick={() => void handleChoice(true)}
          disabled={resolving !== null}
        >
          Send my changes again
        </Button>
      </Dialog.Footer>
    </Dialog>
  );
}

export default AlphaGhostTuneRevertModal;
