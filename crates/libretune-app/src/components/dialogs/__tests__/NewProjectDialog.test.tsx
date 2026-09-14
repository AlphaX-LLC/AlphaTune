import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { vi, describe, it, expect, beforeEach } from 'vitest';

vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import NewProjectDialog from '../NewProjectDialog';

describe('NewProjectDialog', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('renders standard INI project creation when ecu_mode is ini', async () => {
    (invoke as unknown as any).mockImplementation((cmd: string) => {
      if (cmd === 'get_settings') {
        return Promise.resolve({ ecu_mode: 'ini' });
      }
      if (cmd === 'get_serial_ports') {
        return Promise.resolve([]);
      }
      return Promise.resolve([]);
    });

    const inis = [
      { id: 'speeduino_2024', name: 'Speeduino', signature: 'speeduino 2024', path: '/path/to/ini' }
    ];

    render(
      <NewProjectDialog
        isOpen={true}
        onClose={() => {}}
        inis={inis}
        onCreateProject={vi.fn().mockResolvedValue(true)}
        onImportTune={vi.fn()}
        onGenerateBaseMap={vi.fn()}
      />
    );

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(screen.getByText('ECU Definition (INI)')).toBeDefined();
    expect(screen.getByText('Project Name')).toBeDefined();
    expect(screen.getByText('Create Project')).toBeDefined();
    expect(screen.queryByText('Apexi Power FC Protocol Mode')).toBeNull();
  });

  it('renders Power FC setup wizard when ecu_mode is powerfc', async () => {
    const mockPlatforms = [
      { id: '3S-GTE', name: 'Toyota MR2 / Celica (3S-GTE)', description: 'SW20 MR2 Turbo (2.0L Turbo I4)', has_trailing: false },
      { id: '13B-REW', name: 'Mazda RX-7 (13B-REW)', description: 'FD3S RX-7 (1.3L Twin Turbo Rotary)', has_trailing: true },
    ];

    (invoke as unknown as any).mockImplementation((cmd: string) => {
      if (cmd === 'get_settings') {
        return Promise.resolve({ ecu_mode: 'powerfc' });
      }
      if (cmd === 'get_powerfc_platforms') {
        return Promise.resolve(mockPlatforms);
      }
      if (cmd === 'get_serial_ports') {
        return Promise.resolve(['/dev/ttyUSB0']);
      }
      return Promise.resolve();
    });

    const mockCreate = vi.fn().mockResolvedValue(true);
    const mockClose = vi.fn();

    render(
      <NewProjectDialog
        isOpen={true}
        onClose={mockClose}
        inis={[]}
        onCreateProject={mockCreate}
        onImportTune={vi.fn()}
        onGenerateBaseMap={vi.fn()}
      />
    );

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    // Check for Power FC header and elements
    expect(screen.getByText('Apexi Power FC Protocol Mode')).toBeDefined();
    expect(screen.getByText('Import Calibration (.dat / Base)')).toBeDefined();
    expect(screen.getByText('Connect & Download from ECU')).toBeDefined();
    expect(screen.getByText('Engine / Vehicle Platform')).toBeDefined();
    expect(screen.getByText('Start from Factory Base Map')).toBeDefined();
    expect(screen.getByText('Import FC-Edit .dat File')).toBeDefined();
    expect(screen.getByText('Create Project')).toBeDefined();

    // Type project name
    const nameInput = screen.getByPlaceholderText('e.g. My 3S-GTE Power FC Build');
    fireEvent.change(nameInput, { target: { value: 'My MR2 Turbo' } });

    // Click Create Project (offline mode, no ECU connection needed)
    const createBtn = screen.getByText('Create Project');
    fireEvent.click(createBtn);

    await waitFor(() => {
      expect(mockCreate).toHaveBeenCalledWith('My MR2 Turbo', 'powerfc:3S-GTE', null);
      expect(mockClose).toHaveBeenCalled();
    });

    // Test switching to Connect & Download tab
    const downloadTab = screen.getByText('Connect & Download from ECU');
    fireEvent.click(downloadTab);
    expect(screen.getByText('57600 baud (FC-Box / Datalogit)')).toBeDefined();
    expect(screen.getByText('/dev/ttyUSB0')).toBeDefined();
    expect(screen.getByText('Connect & Download')).toBeDefined();
  });
});
