// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AgentServerStatus, RpcStatus } from '../../bindings';
import { AgentTokenSetup } from '../../components/AgentTokenSetup';
import { AgentSettings } from './AgentSettings';

const commands = vi.hoisted(() => ({
  agentsGetServerStatus: vi.fn(),
  agentsGetLauncherCommand: vi.fn(),
  agentsSaveDesktopExtension: vi.fn(),
  agentsStartServer: vi.fn(),
  agentsStopServer: vi.fn(),
  agentsSetRunOnStartup: vi.fn(),
  agentsSetServerPort: vi.fn(),
  agentsListAgents: vi.fn(),
  agentsListCapabilities: vi.fn(),
  agentsRotateAgentToken: vi.fn(),
  agentsSetPaused: vi.fn(),
  agentsUpdateAgent: vi.fn(),
  getWallets: vi.fn(async () => ({ wallets: [] })),
  getRpcStatus: vi.fn(),
}));

const addError = vi.hoisted(() => vi.fn());
const promptIfEnabled = vi.hoisted(() => vi.fn());
const writeText = vi.hoisted(() => vi.fn());
const platform = vi.hoisted(() => vi.fn());

vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform }));

vi.mock('@/bindings', () => ({
  commands,
  events: { syncEvent: { listen: () => Promise.resolve(() => undefined) } },
}));

vi.mock('theme-o-rama', async (importOriginal) => ({
  ...(await importOriginal<typeof import('theme-o-rama')>()),
  useTheme: () => ({ currentTheme: null }),
}));

vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError }),
}));

vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled }),
}));

vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ wallet: null }),
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });

const RPC_WARNING =
  /The RPC server is also running\..*gives whatever access is chosen under RPC Server/;

function renderWith(rpcStatus: RpcStatus) {
  commands.getRpcStatus.mockResolvedValue(rpcStatus);
  render(
    <I18nProvider i18n={i18n}>
      <AgentSettings />
    </I18nProvider>,
  );
}

function serverStatus(changes: Partial<AgentServerStatus> = {}) {
  commands.agentsGetServerStatus.mockResolvedValue({
    runningPort: 9258,
    runOnStartup: true,
    port: 9258,
    error: null,
    available: true,
    ...changes,
  });
}

beforeEach(() => {
  platform.mockReturnValue('macos');
  promptIfEnabled.mockResolvedValue(true);
  serverStatus();
  commands.agentsGetLauncherCommand.mockResolvedValue({
    command: '/Applications/Sage.app/Contents/MacOS/sage-tauri',
    args: ['--mcp'],
    root: null,
  });
  commands.agentsListCapabilities.mockResolvedValue([]);
  commands.agentsListAgents.mockResolvedValue([
    {
      id: 'a',
      name: 'Trading bot',
      capabilities: ['wallet.get_coins'],
      walletScope: { kind: 'allWallets' },
      canRequestPermissions: false,
      paused: false,
      createdAtMs: 1,
      updatedAtMs: 1,
      lastUsedAtMs: null,
    },
  ]);
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe('AgentSettings', () => {
  it('lists agents without an RPC warning while the RPC server is stopped', async () => {
    renderWith({ running: false, error: null });

    expect(await screen.findByText('Trading bot')).toBeDefined();
    expect(screen.getByText('Running')).toBeDefined();
    expect(screen.queryByText(RPC_WARNING)).toBeNull();
    expect(addError).not.toHaveBeenCalled();
  });

  it('warns that the RPC server bypasses agent permissions while it runs', async () => {
    renderWith({ running: true, error: null });

    expect(await screen.findByText(RPC_WARNING)).toBeDefined();
  });

  function controls(action: 'Start' | 'Stop') {
    return {
      button: screen.getByRole<HTMLButtonElement>('button', { name: action }),
      startup: screen.getByRole<HTMLButtonElement>('switch', {
        name: 'Run on startup',
      }),
      port: screen.getByRole<HTMLInputElement>('spinbutton', { name: 'Port' }),
    };
  }

  it('starts and stops the server without changing run on startup', async () => {
    serverStatus({ runningPort: null, runOnStartup: false });
    renderWith({ running: false, error: null });
    await waitFor(() => expect(controls('Start').button.disabled).toBe(false));

    serverStatus({ runOnStartup: false });
    fireEvent.click(controls('Start').button);
    await screen.findByText('Running');
    expect(promptIfEnabled).toHaveBeenCalledTimes(1);
    expect(commands.agentsStartServer).toHaveBeenCalledTimes(1);

    await waitFor(() => expect(controls('Stop').button.disabled).toBe(false));
    serverStatus({ runningPort: null, runOnStartup: false });
    fireEvent.click(controls('Stop').button);
    await screen.findByText('Stopped');
    // Stopping needs no verification.
    expect(promptIfEnabled).toHaveBeenCalledTimes(1);
    expect(commands.agentsStopServer).toHaveBeenCalledTimes(1);
    expect(commands.agentsSetRunOnStartup).not.toHaveBeenCalled();
  });

  it('changes run on startup without starting or stopping the server', async () => {
    renderWith({ running: false, error: null });
    await screen.findByText('Running');
    const { startup } = controls('Stop');
    expect(startup.getAttribute('aria-checked')).toBe('true');

    serverStatus({ runOnStartup: false });
    fireEvent.click(startup);
    await waitFor(() =>
      expect(startup.getAttribute('aria-checked')).toBe('false'),
    );
    expect(promptIfEnabled).toHaveBeenCalledTimes(1);
    expect(commands.agentsSetRunOnStartup).toHaveBeenCalledExactlyOnceWith(
      false,
    );
    expect(screen.getByText('Running')).toBeDefined();
    expect(commands.agentsStartServer).not.toHaveBeenCalled();
    expect(commands.agentsStopServer).not.toHaveBeenCalled();
  });

  it('changes nothing when the user is not verified', async () => {
    promptIfEnabled.mockResolvedValue(false);
    serverStatus({ runningPort: null, runOnStartup: false });
    renderWith({ running: false, error: null });
    await waitFor(() => expect(controls('Start').button.disabled).toBe(false));

    for (const control of ['button', 'startup'] as const) {
      fireEvent.click(controls('Start')[control]);
      await waitFor(() =>
        expect(controls('Start').button.disabled).toBe(false),
      );
    }
    expect(promptIfEnabled).toHaveBeenCalledTimes(2);
    expect(commands.agentsStartServer).not.toHaveBeenCalled();
    expect(commands.agentsSetRunOnStartup).not.toHaveBeenCalled();
  });

  it('shows why a start failed, and keeps the rest usable', async () => {
    const reason = 'Another program is using port 9258.';
    commands.agentsStartServer.mockRejectedValueOnce({ reason });
    serverStatus({ runningPort: null, runOnStartup: false });
    renderWith({ running: false, error: null });
    await waitFor(() => expect(controls('Start').button.disabled).toBe(false));

    serverStatus({ runningPort: null, runOnStartup: false, error: reason });
    fireEvent.click(controls('Start').button);
    expect(await screen.findByText(reason)).toBeDefined();
    expect(addError).toHaveBeenCalledWith({ reason });
    await waitFor(() => expect(controls('Start').button.disabled).toBe(false));
    const add = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Add agent',
    });
    expect(add.disabled).toBe(false);
  });

  it('explains an agents database that did not open, and locks everything', async () => {
    const reason = "The agents database couldn't be opened: disk full";
    serverStatus({
      runningPort: null,
      runOnStartup: false,
      error: reason,
      available: false,
    });
    renderWith({ running: false, error: null });
    expect(await screen.findByText(reason)).toBeDefined();

    const { button, startup, port } = controls('Start');
    const add = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Add agent',
    });
    for (const control of [button, startup, port, add]) {
      expect(control.disabled).toBe(true);
    }
    expect(commands.agentsListCapabilities).not.toHaveBeenCalled();
    expect(addError).not.toHaveBeenCalled();
  });

  it('saves a valid port when leaving the field, for the next start', async () => {
    renderWith({ running: false, error: null });
    await screen.findByText('Running');
    const { port } = controls('Stop');
    expect(port.value).toBe('9258');

    fireEvent.change(port, { target: { value: '1023' } });
    expect(
      screen.getByText('The port must be between 1024 and 65535'),
    ).toBeDefined();
    fireEvent.blur(port);
    expect(port.value).toBe('9258');
    expect(commands.agentsSetServerPort).not.toHaveBeenCalled();

    commands.agentsSetServerPort.mockResolvedValue(null);
    serverStatus({ port: 9300 });
    fireEvent.change(port, { target: { value: '9300' } });
    fireEvent.blur(port);
    await waitFor(() =>
      expect(commands.agentsGetServerStatus).toHaveBeenCalledTimes(2),
    );
    expect(commands.agentsSetServerPort).toHaveBeenCalledExactlyOnceWith(9300);
    expect(port.value).toBe('9300');
    expect(screen.getByText('Running')).toBeDefined();
    expect(commands.agentsStartServer).not.toHaveBeenCalled();
    expect(commands.agentsStopServer).not.toHaveBeenCalled();
  });

  it('sets agents up with the port in use while another one is saved', async () => {
    commands.agentsRotateAgentToken.mockResolvedValue('sage_agent_new');
    serverStatus({ port: 9300 });
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: 'Edit' }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Rotate token' }),
    );
    expect(
      await screen.findByText(/moves from port 9258 to 9300/),
    ).toBeDefined();
    expect(screen.getByText(/claude mcp add/).textContent).toContain(
      'http://127.0.0.1:9258/mcp',
    );
  });

  it('says to start a stopped server before connecting an agent', async () => {
    commands.agentsRotateAgentToken.mockResolvedValue('sage_agent_new');
    serverStatus({ runningPort: null, port: 9300 });
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: 'Edit' }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Rotate token' }),
    );
    expect(
      await screen.findByText(/The agent server is stopped\. Start it/),
    ).toBeDefined();
    expect(screen.queryByText(/moves from port/)).toBeNull();
    expect(screen.getByText(/claude mcp add/).textContent).toContain(
      'http://127.0.0.1:9300/mcp',
    );
  });

  it('locks the server controls through a failed stop and recovery', async () => {
    let fail!: () => void;
    commands.agentsStopServer.mockReturnValueOnce(
      new Promise((_, reject) => {
        fail = () => reject(new Error('Stop failed'));
      }),
    );
    renderWith({ running: false, error: null });
    await screen.findByText('Running');
    const { button, startup, port } = controls('Stop');
    const checkLocked = () => {
      expect(button.disabled && startup.disabled && port.disabled).toBe(true);
      fireEvent.click(button);
      expect(commands.agentsStopServer).toHaveBeenCalledTimes(1);
    };
    fireEvent.click(button);
    checkLocked();

    let recover!: () => void;
    commands.agentsGetServerStatus.mockReturnValueOnce(
      new Promise((resolve) => {
        recover = () =>
          resolve({
            runningPort: null,
            runOnStartup: true,
            port: 9258,
            error: null,
            available: true,
          });
      }),
    );
    fail();
    await waitFor(() =>
      expect(commands.agentsGetServerStatus).toHaveBeenCalledTimes(2),
    );
    checkLocked();
    recover();
    await screen.findByText('Stopped');
    expect(button.disabled || startup.disabled || port.disabled).toBe(false);
  });

  it('waits for permission defaults before allowing a new agent or edits', async () => {
    let finish!: () => void;
    commands.agentsListCapabilities.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = () => resolve([]);
      }),
    );
    renderWith({ running: false, error: null });
    await screen.findByText('Trading bot');
    const add = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Add agent',
    });
    const edit = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Edit',
    });
    expect(add.disabled && edit.disabled).toBe(true);
    finish();
    await waitFor(() => expect(add.disabled || edit.disabled).toBe(false));
  });

  it('keeps the same agent open until rotation finishes', async () => {
    let finish!: (token: string) => void;
    commands.agentsRotateAgentToken.mockReturnValueOnce(
      new Promise<string>((resolve) => {
        finish = resolve;
      }),
    );
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: /^Edit/ }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Rotate token' }),
    );
    await waitFor(() =>
      expect(commands.agentsRotateAgentToken).toHaveBeenCalledWith('a'),
    );

    for (const name of ['Close', 'Cancel']) {
      const button = screen.getByRole<HTMLButtonElement>('button', { name });
      expect(button.disabled).toBe(true);
      fireEvent.click(button);
    }
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(
      screen.getByDisplayValue('Trading bot').hasAttribute('disabled'),
    ).toBe(true);

    finish('sage_agent_new');
    await screen.findByRole('heading', { name: 'Connect Trading bot' });
    fireEvent.click(screen.getByRole('button', { name: 'Done' }));
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('pauses and resumes an agent', async () => {
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: 'Pause' }));
    await waitFor(() =>
      expect(commands.agentsSetPaused).toHaveBeenCalledWith('a', true),
    );
  });

  it('saves an edit only over the agent it was made on', async () => {
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: 'Edit' }));

    // An agent from before the setting existed can't ask.
    const ask = await screen.findByRole('switch', {
      name: 'Can ask for more permissions',
    });
    expect(ask.getAttribute('aria-checked')).toBe('false');
    fireEvent.click(ask);
    fireEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() =>
      expect(commands.agentsUpdateAgent).toHaveBeenCalledWith(
        'a',
        {
          name: 'Trading bot',
          capabilities: ['wallet.get_coins'],
          walletScope: { kind: 'allWallets' },
          canRequestPermissions: true,
        },
        1,
      ),
    );
  });

  it('lets a new agent ask for more', async () => {
    renderWith({ running: false, error: null });
    const add = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Add agent',
    });
    await waitFor(() => expect(add.disabled).toBe(false));
    fireEvent.click(await screen.findByRole('button', { name: 'Add agent' }));
    const ask = await screen.findByRole('switch', {
      name: 'Can ask for more permissions',
    });
    expect(ask.getAttribute('aria-checked')).toBe('true');
  });

  it('shows how to connect each client once an agent has a token', async () => {
    commands.agentsRotateAgentToken.mockResolvedValue('sage_agent_new');
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: /^Edit/ }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Rotate token' }),
    );
    await screen.findByRole('heading', { name: 'Connect Trading bot' });
    // Not Done or Close, where a stray Enter would lose the token.
    expect(document.activeElement).toBe(
      screen.getByRole('tab', { name: 'Claude Code' }),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Copy commands' }));
    await screen.findByRole('button', { name: 'Copied' });
    expect(writeText.mock.lastCall?.[0]).toContain('claude mcp remove sage');

    fireEvent.mouseDown(screen.getByRole('tab', { name: 'Codex' }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Copy commands' }),
    );
    await screen.findByRole('button', { name: 'Copied' });
    expect(writeText.mock.lastCall?.[0]).toMatch(
      /SAGE_AGENT_TOKEN="sage_agent_new"\ncodex mcp add sage /,
    );
  });

  async function showSetup() {
    commands.agentsRotateAgentToken.mockResolvedValue('sage_agent_new');
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: 'Edit' }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Rotate token' }),
    );
    await screen.findByRole('heading', { name: 'Connect Trading bot' });
  }

  it('sets Claude Desktop up to start Sage, whatever the port', async () => {
    serverStatus({ port: 9300 });
    await showSetup();
    expect(screen.getByText(/moves from port 9258 to 9300/)).toBeDefined();
    fireEvent.mouseDown(screen.getByRole('tab', { name: 'Claude Desktop' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Copy config' }));
    await screen.findByRole('button', { name: 'Copied' });
    expect(JSON.parse(writeText.mock.lastCall?.[0]).mcpServers.sage).toEqual({
      command: '/Applications/Sage.app/Contents/MacOS/sage-tauri',
      args: ['--mcp'],
      env: { SAGE_AGENT_TOKEN: 'sage_agent_new' },
    });
    expect(screen.queryByText(/moves from port/)).toBeNull();
    expect(
      screen.getByText(
        /^Open ~\/Library\/Application Support\/Claude\/claude_/,
      ),
    ).toBeDefined();
  });

  async function showDesktopSetup() {
    await showSetup();
    fireEvent.mouseDown(screen.getByRole('tab', { name: 'Claude Desktop' }));
  }

  it('saves the Claude Desktop extension, and says so only if it was saved', async () => {
    commands.agentsSaveDesktopExtension.mockResolvedValue(false);
    await showDesktopSetup();
    const save = await screen.findByRole('button', { name: 'Save extension' });
    fireEvent.click(save);
    await waitFor(() => expect(save).toHaveProperty('disabled', false));
    expect(save.textContent).toBe('Save extension');

    commands.agentsSaveDesktopExtension.mockResolvedValue(true);
    fireEvent.click(save);
    await screen.findByRole('button', { name: 'Saved' });
    expect(addError).not.toHaveBeenCalled();
  });

  it('says to replace the token of an installed extension, for a new agent too', async () => {
    const moved = /If you moved Sage, uninstall the old extension/;
    const installed = /have the Sage extension in.*Plugins → Sage/;
    await showDesktopSetup();
    expect(
      await screen.findByText(/already has the Sage extension.*Plugins → Sage/),
    ).toBeDefined();
    expect(screen.getByText(moved)).toBeDefined();
    expect(screen.queryByText(installed)).toBeNull();
    cleanup();

    render(
      <I18nProvider i18n={i18n}>
        <AgentTokenSetup
          token='sage_agent_new'
          runningPort={9258}
          savedPort={9258}
          runOnStartup
          onRunOnStartupChange={vi.fn()}
          serverLocked={false}
          agentName='Claude Desktop'
          replaced={false}
        />
      </I18nProvider>,
    );
    expect(await screen.findByText(installed)).toBeDefined();
    expect(screen.getByText(moved)).toBeDefined();
  });

  it('reports an extension that could not be saved', async () => {
    const error = { kind: 'internal', reason: 'The disk is full.' };
    commands.agentsSaveDesktopExtension.mockRejectedValue(error);
    await showDesktopSetup();
    fireEvent.click(
      await screen.findByRole('button', { name: 'Save extension' }),
    );
    await waitFor(() => expect(addError).toHaveBeenCalledWith(error));
    expect(screen.queryByRole('button', { name: 'Saved' })).toBeNull();
  });

  it('shows only the Claude Desktop config on Linux', async () => {
    platform.mockReturnValue('linux');
    await showDesktopSetup();
    await screen.findByRole('button', { name: 'Copy config' });
    expect(screen.queryByRole('button', { name: 'Save extension' })).toBeNull();
    expect(screen.queryByText('Use the config file instead')).toBeNull();
  });

  it('names the other config folder only on Windows', async () => {
    const other = /%APPDATA%/;
    await showDesktopSetup();
    await screen.findByRole('button', { name: 'Save extension' });
    expect(screen.queryByText(other)).toBeNull();
    cleanup();

    platform.mockReturnValue('windows');
    await showDesktopSetup();
    expect(await screen.findByText(other)).toBeDefined();
  });

  it('says why Claude Desktop cannot start Sage', async () => {
    commands.agentsGetLauncherCommand.mockRejectedValue({
      kind: 'internal',
      reason: 'Move Sage first.',
    });
    await showSetup();
    fireEvent.mouseDown(screen.getByRole('tab', { name: 'Claude Desktop' }));
    expect(await screen.findByText('Move Sage first.')).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Save extension' })).toBeNull();
  });

  it('offers to run on startup with a new token, and keeps the switch once on', async () => {
    serverStatus({ runOnStartup: false });
    await showSetup();
    const dialog = within(screen.getByRole('dialog'));
    const startup = dialog.getByRole('switch', { name: 'Run on startup' });
    expect(startup.getAttribute('aria-checked')).toBe('false');

    serverStatus({ runOnStartup: true });
    fireEvent.click(startup);
    await waitFor(() =>
      expect(startup.getAttribute('aria-checked')).toBe('true'),
    );
    expect(commands.agentsSetRunOnStartup).toHaveBeenCalledExactlyOnceWith(
      true,
    );
    expect(commands.agentsStartServer).not.toHaveBeenCalled();
  });

  it('does not offer run on startup when it is already on', async () => {
    await showSetup();
    expect(
      within(screen.getByRole('dialog')).queryByRole('switch', {
        name: 'Run on startup',
      }),
    ).toBeNull();
  });

  it('shows an agent named after Claude Desktop its setup first', async () => {
    const [agent] = await commands.agentsListAgents();
    commands.agentsListAgents.mockResolvedValue([
      { ...agent, name: 'Claude Desktop' },
    ]);
    commands.agentsRotateAgentToken.mockResolvedValue('sage_agent_new');
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: 'Edit' }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Rotate token' }),
    );
    const tab = await screen.findByRole('tab', { name: 'Claude Desktop' });
    expect(tab.getAttribute('aria-selected')).toBe('true');
  });
});
