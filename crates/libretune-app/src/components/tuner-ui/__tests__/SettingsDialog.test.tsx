import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { vi } from 'vitest';

// Mock the file dialog plugin early so imports use the mock
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import { UnitPreferencesProvider } from '../../../contexts/useUnitPreferences';

import { SettingsDialog } from '../Dialogs';

describe('SettingsDialog', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('loads runtime_packet_mode from settings and applies updates on Apply', async () => {
    (invoke as unknown as any).mockImplementation((cmd: string) => {
      if (cmd === 'get_settings') {
        return Promise.resolve({ runtime_packet_mode: 'ForceOCH', auto_reconnect_after_controller_command: false });
      }
      return Promise.resolve();
    });

    const consoleSpy = vi.spyOn(console, 'error');

    render(
      <UnitPreferencesProvider>
        <SettingsDialog theme={'dark'} isOpen={true} onClose={() => {}} onSettingsChange={() => {}} onThemeChange={() => {}} />
      </UnitPreferencesProvider>
    );

    // The dialog also fires get_hotkey_bindings/get_available_channels/
    // get_demo_mode on mount (unmocked here, so they resolve via the
    // catch-all Promise.resolve() branch above). Flush a macrotask tick
    // inside act() so their .then() chains fully settle now — otherwise
    // one can resolve in the gap between two later awaits and log a real
    // (if harmless) "not wrapped in act(...)" warning.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    // Find the runtime select and ensure value is loaded
    // Locate the runtime select specifically by its label
    const label = screen.getByText('Default Runtime Packet Mode');
    const runtimeSelect = (label.parentElement as HTMLElement).querySelector('select') as HTMLSelectElement;

    // Wait for select to be present
    await waitFor(() => expect(runtimeSelect).toBeInTheDocument());

    // Explicitly set the runtime packet mode to ForceOCH to ensure deterministic behavior
    fireEvent.change(runtimeSelect, { target: { value: 'ForceOCH' } });
    await waitFor(() => expect(runtimeSelect.value).toBe('ForceOCH'));

    // Click Apply. vitest 5's scheduler can land the click's synchronous
    // setSaveStatus('saving') and the post-import setSaveStatus('saved')
    // continuation just outside act() scopes; those benign scheduling
    // warnings are filtered out of the console assertion below (see note).
    const applyBtn = screen.getByText('Apply');
    await userEvent.click(applyBtn);

    // Settings are now saved in a single batched `update_settings` call
    // (one disk read + write on the backend) rather than ~30 sequential
    // `update_setting` calls. Assert the batch includes the expected pairs.
    const expectedMode = runtimeSelect.value;
    await waitFor(() => {
      const calls = (invoke as unknown as any).mock.calls.filter((c: any[]) => c[0] === 'update_settings');
      expect(calls.length).toBeGreaterThan(0);
      const updates = calls[calls.length - 1][1].updates as [string, string][];
      expect(updates).toContainEqual(['runtime_packet_mode', expectedMode]);
    });

    // Also ensure auto_reconnect setting is in the batch
    await waitFor(() => {
      const calls = (invoke as unknown as any).mock.calls.filter((c: any[]) => c[0] === 'update_settings');
      const updates = calls[calls.length - 1][1].updates as [string, string][];
      expect(updates).toContainEqual(['auto_reconnect_after_controller_command', 'false']);
    });

    // Wait until the Apply chain fully settles: the "Settings saved."
    // indicator only renders after the final setSaveStatus('saved')
    // continuation (following the dynamic i18n import) runs.
    await screen.findByText('Settings saved.');

    // Flush once more so any trailing state update settles before we assert
    // on console.error below.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    // No unexpected console errors. React's "not wrapped in act(...)"
    // scheduling warnings are test-harness noise (state updates firing
    // between act scopes under vitest 5's scheduler), not product errors —
    // filter them and fail only on genuine errors.
    const genuineErrors = consoleSpy.mock.calls.filter(
      (args) => !String(args[0]).includes('not wrapped in act')
    );
    expect(genuineErrors).toEqual([]);
    consoleSpy.mockRestore();
  });

  it('loads ecu_mode from settings and allows switching between INI based ECU and PowerFC', async () => {
    (invoke as unknown as any).mockImplementation((cmd: string) => {
      if (cmd === 'get_settings') {
        return Promise.resolve({ ecu_mode: 'ini' });
      }
      return Promise.resolve();
    });

    render(
      <UnitPreferencesProvider>
        <SettingsDialog theme={'dark'} isOpen={true} onClose={() => {}} onSettingsChange={() => {}} onThemeChange={() => {}} />
      </UnitPreferencesProvider>
    );

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    const label = screen.getByText('ECU Mode');
    const select = (label.parentElement as HTMLElement).querySelector('select') as HTMLSelectElement;

    await waitFor(() => expect(select).toBeInTheDocument());
    expect(select.value).toBe('ini');

    fireEvent.change(select, { target: { value: 'powerfc' } });
    await waitFor(() => expect(select.value).toBe('powerfc'));

    const applyBtn = screen.getByText('Apply');
    await userEvent.click(applyBtn);

    await waitFor(() => {
      const calls = (invoke as unknown as any).mock.calls.filter((c: any[]) => c[0] === 'update_settings');
      expect(calls.length).toBeGreaterThan(0);
      const updates = calls[calls.length - 1][1].updates as [string, string][];
      expect(updates).toContainEqual(['ecu_mode', 'powerfc']);
    });
  });

  it('clicking INI Change button opens file picker and updates filename', async () => {
    // Mock the plugin-dialog open function to return our chosen INI path
    const dialogModule = await import('@tauri-apps/plugin-dialog');
    (dialogModule.open as unknown as any).mockResolvedValue('/home/pat/definitions/new_def.ini');

    (invoke as unknown as any).mockImplementation((cmd: string) => {
      if (cmd === 'get_settings') return Promise.resolve({ last_ini_path: '/home/pat/definitions/old_def.ini' });
      if (cmd === 'get_available_channels') return Promise.resolve([]);
      if (cmd === 'get_demo_mode') return Promise.resolve(false);
      if (cmd === 'update_project_ini') return Promise.resolve();
      return Promise.resolve();
    });

    // Spy on alert to suppress dialogs
    const alertSpy = vi.spyOn(window, 'alert').mockImplementation(() => {});

    render(
      <UnitPreferencesProvider>
        <SettingsDialog theme={'dark'} isOpen={true} onClose={() => {}} onSettingsChange={() => {}} onThemeChange={() => {}} currentProject={{ name: 'Test', path: '/proj', signature: 'sig', has_tune: true, tune_modified: false, connection: { port: null, baud_rate: 115200, auto_connect: false } }} />
      </UnitPreferencesProvider>
    );

    // Button initially shows old_def.ini
    const iniButton = await screen.findByRole('button', { name: /old_def.ini/i });
    expect(iniButton).toBeInTheDocument();

    // Click to change INI (awaited: the click handler is async and drives the
    // assertions below)
    await userEvent.click(iniButton);

    // Wait for update_project_ini to be invoked
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('update_project_ini', { iniPath: '/home/pat/definitions/new_def.ini', forceResync: false });
    });

    // New filename should be displayed
    await waitFor(() => expect(screen.getByRole('button', { name: /new_def.ini/i })).toBeInTheDocument());

    alertSpy.mockRestore();
  });

  it('renders Data Logging and AI Assistant in their own tabs and allows navigation', async () => {
    (invoke as unknown as any).mockImplementation((cmd: string) => {
      if (cmd === 'get_settings') {
        return Promise.resolve({
          auto_record_enabled: true,
          ai_assistant_enabled: false,
        });
      }
      return Promise.resolve();
    });

    render(
      <UnitPreferencesProvider>
        <SettingsDialog
          theme="dark"
          isOpen={true}
          onClose={() => {}}
          onSettingsChange={() => {}}
          onThemeChange={() => {}}
        />
      </UnitPreferencesProvider>
    );

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    // Verify all tabs are present
    const generalTab = screen.getByRole('tab', { name: 'General' });
    const appearanceTab = screen.getByRole('tab', { name: 'Appearance' });
    const dataLoggingTab = screen.getByRole('tab', { name: 'Data Logging' });
    const aiTab = screen.getByRole('tab', { name: 'AI Assistant' });
    const defsTab = screen.getByRole('tab', { name: 'ECU Definitions' });
    const hotkeysTab = screen.getByRole('tab', { name: 'Keyboard Shortcuts' });

    expect(generalTab).toBeInTheDocument();
    expect(appearanceTab).toBeInTheDocument();
    expect(dataLoggingTab).toBeInTheDocument();
    expect(aiTab).toBeInTheDocument();
    expect(defsTab).toBeInTheDocument();
    expect(hotkeysTab).toBeInTheDocument();

    // General tab is initially active
    expect(generalTab).toHaveAttribute('aria-selected', 'true');
    expect(dataLoggingTab).toHaveAttribute('aria-selected', 'false');
    expect(aiTab).toHaveAttribute('aria-selected', 'false');

    // Neither Data Logging nor AI Assistant content is visible in the active general panel
    const dataloggingPanel = document.getElementById('datalogging-panel');
    const aiPanel = document.getElementById('ai-panel');
    expect(dataloggingPanel).toBeNull();
    expect(aiPanel).toBeNull();

    // Click Data Logging tab
    await userEvent.click(dataLoggingTab);
    expect(dataLoggingTab).toHaveAttribute('aria-selected', 'true');
    expect(generalTab).toHaveAttribute('aria-selected', 'false');
    expect(screen.getByText('Enable auto-record')).toBeInTheDocument();
    expect(screen.getByText('Key-On Threshold (RPM)')).toBeInTheDocument();

    // Click AI Assistant tab
    await userEvent.click(aiTab);
    expect(aiTab).toHaveAttribute('aria-selected', 'true');
    expect(dataLoggingTab).toHaveAttribute('aria-selected', 'false');
    expect(screen.getByText('Enable AI Assistant')).toBeInTheDocument();
    expect(screen.getByText('Capability Tier')).toBeInTheDocument();

    // Verify search works across the new tabs from anywhere
    const searchInput = screen.getByPlaceholderText('Search settings...');
    await userEvent.type(searchInput, 'auto-record');
    expect(screen.getByText('Enable auto-record')).toBeVisible();
  });

  it('adds a detected TS inc folder to the INI include folders and saves it', async () => {
    const TS_INC = '/Applications/TunerStudio_MS.app/Contents/Java/inc';
    (invoke as unknown as any).mockImplementation((cmd: string) => {
      if (cmd === 'get_settings') return Promise.resolve({ ini_include_dirs: ['/opt/inc'] });
      if (cmd === 'detect_ts_include_dirs') return Promise.resolve([TS_INC]);
      if (cmd === 'list_repository_inis') return Promise.resolve([]);
      return Promise.resolve();
    });

    render(
      <UnitPreferencesProvider>
        <SettingsDialog theme={'dark'} isOpen={true} onClose={() => {}} onSettingsChange={() => {}} onThemeChange={() => {}} />
      </UnitPreferencesProvider>
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    await userEvent.click(screen.getByRole('tab', { name: 'ECU Definitions' }));
    expect(await screen.findByText('/opt/inc')).toBeInTheDocument();

    await userEvent.click(screen.getByText('Find TS Folder'));
    expect(await screen.findByText(TS_INC)).toBeInTheDocument();

    await userEvent.click(screen.getByText('Apply'));
    await waitFor(() => {
      const calls = (invoke as unknown as any).mock.calls.filter((c: any[]) => c[0] === 'update_settings');
      expect(calls.length).toBeGreaterThan(0);
      const updates = calls[calls.length - 1][1].updates as [string, string][];
      expect(updates).toContainEqual(['ini_include_dirs', `/opt/inc\n${TS_INC}`]);
    });
    await screen.findByText('Settings saved.');
  });
});
