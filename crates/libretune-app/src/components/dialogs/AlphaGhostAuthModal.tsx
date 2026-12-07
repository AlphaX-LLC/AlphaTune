import { useEffect, useState } from 'react';
import { AlertTriangle, Eye, EyeOff, KeyRound, Loader2, ShieldAlert } from 'lucide-react';
import { Button, Dialog } from '../common';
import '../tuner-ui/Dialogs.css';

export type AlphaGhostAuthMode =
  | 'password'
  | 'unprotected'
  | 'locked_out'
  | 'missing_auth_tag';

export interface AlphaGhostAuthModalProps {
  open: boolean;
  mode: AlphaGhostAuthMode;
  target: string;
  protoVer?: number;
  attemptsLeft?: number;
  warning?: string | null;
  errorMessage?: string | null;
  submitting?: boolean;
  onSubmitPassword: (password: string, remember: boolean) => Promise<void> | void;
  onConfirmUnprotected: () => Promise<void> | void;
  onCancel: () => Promise<void> | void;
}

export function AlphaGhostAuthModal({
  open,
  mode,
  target,
  protoVer,
  attemptsLeft = 3,
  warning,
  errorMessage,
  submitting = false,
  onSubmitPassword,
  onConfirmUnprotected,
  onCancel,
}: AlphaGhostAuthModalProps) {
  const [password, setPassword] = useState('');
  const [showPassword, setShowPassword] = useState(false);
  const [remember, setRemember] = useState(false);

  // Clear password buffer whenever modal closes or switches away from password mode.
  useEffect(() => {
    if (!open || mode !== 'password') {
      setPassword('');
      setShowPassword(false);
    }
  }, [open, mode]);

  const title =
    mode === 'locked_out'
      ? 'alphaGhost ECU Locked Out'
      : mode === 'unprotected'
        ? 'Unprotected alphaGhost ECU'
        : mode === 'missing_auth_tag'
          ? 'INI Missing alphaGhost Auth Metadata'
          : 'alphaGhost ECU Authentication';

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting || !password) return;
    const pw = password;
    setPassword('');
    void onSubmitPassword(pw, remember);
  };

  return (
    <Dialog
      open={open}
      onClose={() => {
        if (!submitting) void onCancel();
      }}
      title={title}
      size="sm"
      closeOnBackdrop={!submitting}
      closeOnEscape={!submitting}
    >
      {mode === 'password' && (
        <form onSubmit={handleSubmit}>
          <Dialog.Body>
            <div className="dialog-info" style={{ marginBottom: 12 }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 4 }}>
                <KeyRound size={16} />
                <span>
                  Enter the password for <strong>{target || 'alphaGhost'}</strong>
                  {protoVer !== undefined ? ` (auth v${protoVer})` : ''}.
                </span>
              </div>
            </div>

            {errorMessage && (
              <div className="dialog-error" style={{ marginBottom: 10 }}>
                {errorMessage}
              </div>
            )}

            {warning && (
              <div
                className="dialog-warning"
                style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 10 }}
              >
                <AlertTriangle size={16} />
                <span>{warning}</span>
              </div>
            )}

            {attemptsLeft < 3 && (
              <p className="field-help" style={{ marginBottom: 10 }}>
                Attempts remaining before lockout: <strong>{attemptsLeft}</strong>
              </p>
            )}

            <div className="dialog-form-group">
              <label htmlFor="alphaghost-auth-password">ECU Password</label>
              <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
                <input
                  id="alphaghost-auth-password"
                  type={showPassword ? 'text' : 'password'}
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  disabled={submitting}
                  autoFocus
                  autoComplete="off"
                  placeholder="Enter ECU password"
                  style={{ flex: 1 }}
                />
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  onClick={() => setShowPassword((v) => !v)}
                  disabled={submitting}
                  aria-label={showPassword ? 'Hide password' : 'Show password'}
                >
                  {showPassword ? <EyeOff size={14} /> : <Eye size={14} />}
                </Button>
              </div>
            </div>

            <div className="dialog-form-group">
              <label style={{ display: 'flex', alignItems: 'center', gap: 8, cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={remember}
                  onChange={(e) => setRemember(e.target.checked)}
                  disabled={submitting}
                />
                <span>Remember on this computer</span>
              </label>
            </div>

            {submitting && (
              <div
                style={{ display: 'flex', alignItems: 'center', gap: 8, marginTop: 8, opacity: 0.85 }}
                role="status"
              >
                <Loader2 size={16} className="spin" />
                <span>Authenticating with ECU…</span>
              </div>
            )}
          </Dialog.Body>

          <Dialog.Footer>
            <Button
              type="button"
              variant="secondary"
              onClick={() => void onCancel()}
              disabled={submitting}
            >
              Cancel
            </Button>
            <Button type="submit" variant="primary" disabled={submitting || !password}>
              {submitting ? 'Connecting…' : 'Connect'}
            </Button>
          </Dialog.Footer>
        </form>
      )}

      {mode === 'locked_out' && (
        <>
          <Dialog.Body>
            <div className="dialog-error" style={{ display: 'flex', alignItems: 'flex-start', gap: 10 }}>
              <ShieldAlert size={18} style={{ flexShrink: 0, marginTop: 2 }} />
              <div>
                <strong>Too many wrong password attempts.</strong>
                <p style={{ margin: '6px 0 0' }}>
                  Key off, wait, key on, then connect again
                </p>
              </div>
            </div>
          </Dialog.Body>
          <Dialog.Footer>
            <Button variant="primary" onClick={() => void onCancel()}>
              Close
            </Button>
          </Dialog.Footer>
        </>
      )}

      {mode === 'unprotected' && (
        <>
          <Dialog.Body>
            <div className="dialog-warning" style={{ display: 'flex', alignItems: 'flex-start', gap: 10 }}>
              <AlertTriangle size={18} style={{ flexShrink: 0, marginTop: 2 }} />
              <div>
                <strong>ECU has no password protection</strong>
                <p style={{ margin: '6px 0 0' }}>
                  The connected <strong>{target || 'alphaGhost'}</strong> ECU does not enforce
                  authentication. Do you want to continue connecting without a password?
                </p>
              </div>
            </div>
          </Dialog.Body>
          <Dialog.Footer>
            <Button variant="secondary" onClick={() => void onCancel()} disabled={submitting}>
              Cancel
            </Button>
            <Button
              variant="primary"
              onClick={() => void onConfirmUnprotected()}
              disabled={submitting}
            >
              {submitting ? 'Connecting…' : 'Continue without password'}
            </Button>
          </Dialog.Footer>
        </>
      )}

      {mode === 'missing_auth_tag' && (
        <>
          <Dialog.Body>
            <div className="dialog-error" style={{ display: 'flex', alignItems: 'flex-start', gap: 10 }}>
              <AlertTriangle size={18} style={{ flexShrink: 0, marginTop: 2 }} />
              <div>
                <strong>Load the INI that matches this firmware build</strong>
                <p style={{ margin: '6px 0 0' }}>
                  {errorMessage ||
                    'The active ECU definition does not contain the alphaGhost authentication tag required to verify this ECU.'}
                </p>
              </div>
            </div>
          </Dialog.Body>
          <Dialog.Footer>
            <Button variant="primary" onClick={() => void onCancel()}>
              Close
            </Button>
          </Dialog.Footer>
        </>
      )}
    </Dialog>
  );
}

export default AlphaGhostAuthModal;
