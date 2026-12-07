import { useEffect, useState } from 'react';
import { Eye, EyeOff, KeyRound, Loader2 } from 'lucide-react';
import { invoke } from '@tauri-apps/api/core';
import { Button, Dialog } from '../common';
import '../tuner-ui/Dialogs.css';

export interface AlphaGhostChangePasswordDialogProps {
  open: boolean;
  onClose: () => void;
  onSuccess?: () => void;
  /** Optional override for tests; defaults to Tauri `change_alphaghost_password`. */
  onSubmitPasswordChange?: (oldPw: string, newPw: string) => Promise<void>;
}

function validateNewPassword(pw: string): string | null {
  if (pw.length < 4 || pw.length > 32) {
    return 'New password must be between 4 and 32 characters.';
  }
  for (let i = 0; i < pw.length; i++) {
    const code = pw.charCodeAt(i);
    if (code < 0x20 || code > 0x7e) {
      return 'New password must contain printable ASCII characters only.';
    }
  }
  return null;
}

export function AlphaGhostChangePasswordDialog({
  open,
  onClose,
  onSuccess,
  onSubmitPasswordChange,
}: AlphaGhostChangePasswordDialogProps) {
  const [oldPassword, setOldPassword] = useState('');
  const [newPassword, setNewPassword] = useState('');
  const [confirmPassword, setConfirmPassword] = useState('');
  const [showPasswords, setShowPasswords] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setOldPassword('');
      setNewPassword('');
      setConfirmPassword('');
      setShowPasswords(false);
      setError(null);
      setSubmitting(false);
    }
  }, [open]);

  const recommendLength = newPassword.length > 0 && newPassword.length < 10;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting) return;

    const validationErr = validateNewPassword(newPassword);
    if (validationErr) {
      setError(validationErr);
      return;
    }
    if (newPassword !== confirmPassword) {
      setError('New password and confirmation do not match.');
      return;
    }

    setSubmitting(true);
    setError(null);
    const oldPw = oldPassword;
    const newPw = newPassword;

    try {
      if (onSubmitPasswordChange) {
        await onSubmitPasswordChange(oldPw, newPw);
      } else {
        await invoke('change_alphaghost_password', { oldPw, newPw });
      }
      setOldPassword('');
      setNewPassword('');
      setConfirmPassword('');
      onSuccess?.();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={() => {
        if (!submitting) onClose();
      }}
      title="Change alphaGhost ECU Password"
      size="sm"
      closeOnBackdrop={!submitting}
      closeOnEscape={!submitting}
    >
      <form onSubmit={handleSubmit}>
        <Dialog.Body>
          <div className="dialog-info" style={{ marginBottom: 12 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <KeyRound size={16} />
              <span>Engine must be stopped (0 RPM) to change the ECU password.</span>
            </div>
          </div>

          {error && (
            <div className="dialog-error" style={{ marginBottom: 10 }}>
              {error}
            </div>
          )}

          <div className="dialog-form-group">
            <label htmlFor="ag-old-password">Current Password</label>
            <input
              id="ag-old-password"
              type={showPasswords ? 'text' : 'password'}
              value={oldPassword}
              onChange={(e) => setOldPassword(e.target.value)}
              disabled={submitting}
              autoComplete="off"
              autoFocus
            />
          </div>

          <div className="dialog-form-group">
            <label htmlFor="ag-new-password">New Password (4–32 printable ASCII)</label>
            <input
              id="ag-new-password"
              type={showPasswords ? 'text' : 'password'}
              value={newPassword}
              onChange={(e) => setNewPassword(e.target.value)}
              disabled={submitting}
              autoComplete="off"
            />
            {recommendLength ? (
              <p className="field-help" style={{ color: 'var(--warning, #f59e0b)' }}>
                Recommended: use at least 10 characters for stronger ECU protection.
              </p>
            ) : (
              <p className="field-help">
                4–32 printable ASCII characters (10+ characters recommended).
              </p>
            )}
          </div>

          <div className="dialog-form-group">
            <label htmlFor="ag-confirm-password">Confirm New Password</label>
            <input
              id="ag-confirm-password"
              type={showPasswords ? 'text' : 'password'}
              value={confirmPassword}
              onChange={(e) => setConfirmPassword(e.target.value)}
              disabled={submitting}
              autoComplete="off"
            />
          </div>

          <div className="dialog-form-group">
            <Button
              type="button"
              variant="secondary"
              size="sm"
              onClick={() => setShowPasswords((v) => !v)}
              disabled={submitting}
            >
              {showPasswords ? (
                <>
                  <EyeOff size={14} /> Hide passwords
                </>
              ) : (
                <>
                  <Eye size={14} /> Show passwords
                </>
              )}
            </Button>
          </div>

          {submitting && (
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }} role="status">
              <Loader2 size={16} className="spin" />
              <span>Updating ECU password…</span>
            </div>
          )}
        </Dialog.Body>

        <Dialog.Footer>
          <Button type="button" variant="secondary" onClick={onClose} disabled={submitting}>
            Cancel
          </Button>
          <Button
            type="submit"
            variant="primary"
            disabled={submitting || !oldPassword || !newPassword || !confirmPassword}
          >
            {submitting ? 'Saving…' : 'Change Password'}
          </Button>
        </Dialog.Footer>
      </form>
    </Dialog>
  );
}

export default AlphaGhostChangePasswordDialog;
