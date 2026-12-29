// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RpcStatus } from '../../bindings';
import { AgentSettings } from './AgentSettings';

const commands = vi.hoisted(() => ({
  agentsGetServerStatus: vi.fn(),
  agentsSetServerSettings: vi.fn(),
  agentsListAgents: vi.fn(),
  agentsListCapabilities: vi.fn(),
  agentsRotateAgentToken: vi.fn(),
  agentsSetPaused: vi.fn(),
  agentsUpdateAgent: vi.fn(),
  getWallets: vi.fn(async () => ({ wallets: [] })),
  getRpcStatus: vi.fn(),
}));

const addError = vi.hoisted(() => vi.fn());
const writeText = vi.hoisted(() => vi.fn());

vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));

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
  useBiometric: () => ({ promptIfEnabled: () => Promise.resolve(true) }),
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

beforeEach(() => {
  commands.agentsGetServerStatus.mockResolvedValue({
    running: true,
    enabled: true,
    port: 9258,
    startError: null,
  });
  commands.agentsListCapabilities.mockResolvedValue([]);
  commands.agentsListAgents.mockResolvedValue([
    {
      id: 'a',
      name: 'Trading bot',
      level: null,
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

  it('locks port and server controls through a failed shutdown and recovery', async () => {
    let fail!: () => void;
    commands.agentsSetServerSettings.mockReturnValueOnce(
      new Promise((_, reject) => {
        fail = () => reject(new Error('Stop failed'));
      }),
    );
    renderWith({ running: false, error: null });
    await screen.findByText('Running');
    const toggle = screen.getByRole<HTMLButtonElement>('switch', {
      name: 'Enable agent server',
    });
    const port = screen.getByLabelText<HTMLInputElement>('Port');
    fireEvent.change(port, { target: { value: '9261' } });
    const apply = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Apply',
    });
    const checkLocked = () => {
      expect(toggle.disabled && port.disabled && apply.disabled).toBe(true);
      fireEvent.click(apply);
      expect(commands.agentsSetServerSettings).toHaveBeenCalledExactlyOnceWith(
        false,
        9261,
      );
    };
    fireEvent.click(toggle);
    checkLocked();
    let recover!: () => void;
    commands.agentsGetServerStatus.mockReturnValueOnce(
      new Promise((resolve) => {
        recover = () =>
          resolve({
            running: false,
            enabled: false,
            port: 9258,
            startError: null,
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
    expect(toggle.disabled || port.disabled || apply.disabled).toBe(false);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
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
          access: {
            kind: 'custom',
            capabilities: ['wallet.get_coins'],
            canRequestPermissions: true,
          },
          walletScope: { kind: 'allWallets' },
        },
        1,
      ),
    );
  });

  it('saves a level in place of the individual permissions', async () => {
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: 'Edit' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Use a level' }));
    expect(
      screen.queryByText(/replaces the permissions you chose/),
    ).not.toBeNull();
    fireEvent.click(screen.getByRole('radio', { name: 'Transact' }));
    fireEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() =>
      expect(commands.agentsUpdateAgent).toHaveBeenCalledWith(
        'a',
        {
          name: 'Trading bot',
          access: { kind: 'level', level: 'transact' },
          walletScope: { kind: 'allWallets' },
        },
        1,
      ),
    );
  });

  it('starts a new agent on Read only, and individually with what that allows', async () => {
    const capability = (key: string, label: string, levels: string[]) => ({
      key,
      label,
      description: label,
      externallyObservable: false,
      revealsSecrets: false,
      group: 'read',
      grantedByDefault: false,
      levels,
    });
    commands.agentsListCapabilities.mockResolvedValue([
      capability('wallet.get_coins', 'Read coins', ['readOnly', 'transact']),
      capability('wallet.send_xch', 'Send XCH', ['transact']),
    ]);
    renderWith({ running: false, error: null });
    const add = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Add agent',
    });
    await waitFor(() => expect(add.disabled).toBe(false));
    fireEvent.click(await screen.findByRole('button', { name: 'Add agent' }));
    const level = await screen.findByRole<HTMLInputElement>('radio', {
      name: 'Read only',
    });
    expect(level.checked).toBe(true);
    expect(
      screen.queryByRole('switch', { name: /Can ask for more/ }),
    ).toBeNull();

    fireEvent.click(
      screen.getByRole('button', { name: 'Choose individually' }),
    );
    const granted = (name: RegExp) =>
      screen.getByRole<HTMLInputElement>('checkbox', { name });
    expect(granted(/Read coins/).checked).toBe(true);
    expect(granted(/Send XCH/).checked).toBe(false);
    const ask = await screen.findByRole('switch', {
      name: 'Can ask for more permissions',
    });
    expect(ask.getAttribute('aria-checked')).toBe('true');
  });

  it('can rotate the token of an agent with a level', async () => {
    const [agent] = await commands.agentsListAgents();
    commands.agentsListAgents.mockResolvedValue([
      { ...agent, level: 'readOnly' },
    ]);
    renderWith({ running: false, error: null });
    fireEvent.click(await screen.findByRole('button', { name: /^Edit/ }));
    const rotate = await screen.findByRole<HTMLButtonElement>('button', {
      name: 'Rotate token',
    });
    expect(rotate.disabled).toBe(false);
    fireEvent.click(screen.getByRole('radio', { name: 'Transact' }));
    expect(rotate.disabled).toBe(true);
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
});
