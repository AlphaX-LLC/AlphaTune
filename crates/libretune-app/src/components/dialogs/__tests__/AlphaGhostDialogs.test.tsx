import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import AlphaGhostAuthModal from '../AlphaGhostAuthModal';
import AlphaGhostChangePasswordDialog from '../AlphaGhostChangePasswordDialog';
import AlphaGhostTuneRevertModal from '../AlphaGhostTuneRevertModal';
import { ConnectionDialog } from '../../tuner-ui/Dialogs';

describe('AlphaGhost dialogs & ConnectionDialog integration', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('AlphaGhostAuthModal toggles mask, submits password + remember, and renders lockout/unprotected/missing-tag states', () => {
    const onSubmitPassword = vi.fn();
    const onConfirmUnprotected = vi.fn();
    const onCancel = vi.fn();

    const { rerender } = render(
      <AlphaGhostAuthModal
        open={true}
        mode="password"
        target="sh7055"
        protoVer={1}
        attemptsLeft={1}
        warning="One try left before lockout"
        errorMessage="Wrong password"
        onSubmitPassword={onSubmitPassword}
        onConfirmUnprotected={onConfirmUnprotected}
        onCancel={onCancel}
      />
    );

    expect(screen.getByText('One try left before lockout')).toBeInTheDocument();
    expect(screen.getByText(/Attempts remaining before lockout/)).toBeInTheDocument();

    const input = screen.getByLabelText('ECU Password') as HTMLInputElement;
    expect(input.type).toBe('password');
    fireEvent.click(screen.getByRole('button', { name: 'Show password' }));
    expect(input.type).toBe('text');

    fireEvent.change(input, { target: { value: 'secret1234' } });
    fireEvent.click(screen.getByLabelText('Remember on this computer'));
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));

    expect(onSubmitPassword).toHaveBeenCalledWith('secret1234', true);

    rerender(
      <AlphaGhostAuthModal
        open={true}
        mode="locked_out"
        target="sh7055"
        onSubmitPassword={onSubmitPassword}
        onConfirmUnprotected={onConfirmUnprotected}
        onCancel={onCancel}
      />
    );
    expect(screen.getByText('Key off, wait, key on, then connect again')).toBeInTheDocument();

    rerender(
      <AlphaGhostAuthModal
        open={true}
        mode="unprotected"
        target="simk41"
        onSubmitPassword={onSubmitPassword}
        onConfirmUnprotected={onConfirmUnprotected}
        onCancel={onCancel}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: 'Continue without password' }));
    expect(onConfirmUnprotected).toHaveBeenCalledTimes(1);

    rerender(
      <AlphaGhostAuthModal
        open={true}
        mode="missing_auth_tag"
        target="sh7055"
        onSubmitPassword={onSubmitPassword}
        onConfirmUnprotected={onConfirmUnprotected}
        onCancel={onCancel}
      />
    );
    expect(screen.getByText('Load the INI that matches this firmware build')).toBeInTheDocument();
  });

  it('AlphaGhostChangePasswordDialog validates ASCII length, recommends >= 10 chars, and submits', async () => {
    (invoke as unknown as ReturnType<typeof vi.fn>).mockResolvedValue(undefined);
    const onClose = vi.fn();
    const onSuccess = vi.fn();

    render(
      <AlphaGhostChangePasswordDialog open={true} onClose={onClose} onSuccess={onSuccess} />
    );

    fireEvent.change(screen.getByLabelText('Current Password'), { target: { value: 'alphax' } });
    fireEvent.change(screen.getByLabelText('New Password (4–32 printable ASCII)'), {
      target: { value: 'shortpw' },
    });
    expect(screen.getByText(/Recommended: use at least 10 characters/)).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText('New Password (4–32 printable ASCII)'), {
      target: { value: 'strongpassword12' },
    });
    fireEvent.change(screen.getByLabelText('Confirm New Password'), {
      target: { value: 'strongpassword12' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Change Password' }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('change_alphaghost_password', {
        oldPw: 'alphax',
        newPw: 'strongpassword12',
      });
    });
    expect(onSuccess).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('AlphaGhostTuneRevertModal exposes Send my changes again and Use the ECU\'s tune', async () => {
    const onResolve = vi.fn().mockResolvedValue(undefined);
    const onClose = vi.fn();

    render(
      <AlphaGhostTuneRevertModal
        open={true}
        ecuCrc={0x11223344}
        localCrc={0xAABBCCDD}
        onResolve={onResolve}
        onClose={onClose}
      />
    );

    expect(screen.getByText('0x11223344')).toBeInTheDocument();
    expect(screen.getByText('0xAABBCCDD')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Send my changes again' }));
    await waitFor(() => expect(onResolve).toHaveBeenCalledWith(true));

    fireEvent.click(screen.getByRole('button', { name: "Use the ECU's tune" }));
    await waitFor(() => expect(onResolve).toHaveBeenCalledWith(false));
  });

  it('ConnectionDialog shows alphaGhost K-line mode, voltage warning (<11V -> NO 12 V), and KKL Save Tune warning', async () => {
    (invoke as unknown as ReturnType<typeof vi.fn>).mockImplementation((cmd: string) => {
      if (cmd === 'list_alphaghost_adapters') {
        return Promise.resolve([
          { kind: 'open_port2', device: '/dev/ttyACM0', label: 'Tactrix OpenPort 2.0 (/dev/ttyACM0)' },
          { kind: 'kkl', device: '/dev/ttyUSB0', label: '/dev/ttyUSB0 — FTDI KKL' },
        ]);
      }
      if (cmd === 'probe_alphaghost_voltage') {
        return Promise.resolve(10.4);
      }
      return Promise.resolve(null);
    });

    const onConnectAlphaGhost = vi.fn();

    render(
      <ConnectionDialog
        isOpen={true}
        onClose={() => {}}
        ports={['/dev/ttyUSB0']}
        selectedPort="/dev/ttyUSB0"
        baudRate={115200}
        timeoutMs={2000}
        connectionType="AlphaGhost"
        alphaGhostNativeEnabled={true}
        onConnectAlphaGhost={onConnectAlphaGhost}
        connected={false}
        connecting={false}
        onPortChange={() => {}}
        onBaudChange={() => {}}
        onTimeoutChange={() => {}}
        onConnect={() => {}}
        onDisconnect={() => {}}
        onRefreshPorts={() => {}}
      />
    );

    expect(screen.getByText('alphaGhost K-line')).toBeInTheDocument();
    await screen.findByText(/NO 12 V/);

    const targetSelect = screen.getByLabelText('Target ECU') as HTMLSelectElement;
    fireEvent.change(targetSelect, { target: { value: 'mitsu_h8539' } });
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));

    expect(onConnectAlphaGhost).toHaveBeenCalledWith({
      adapter: { kind: 'open_port2', device: '/dev/ttyACM0', label: 'Tactrix OpenPort 2.0 (/dev/ttyACM0)' },
      targetHint: 'mitsu_h8539',
    });

    const adapterSelect = screen.getByLabelText('K-line Adapter') as HTMLSelectElement;
    fireEvent.change(adapterSelect, { target: { value: '/dev/ttyUSB0' } });
    await screen.findByText(/KKL serial adapters cannot perform/i);
  });
});
