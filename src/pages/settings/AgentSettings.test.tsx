// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RpcStatus } from '../../bindings';
import { AgentSettings } from './AgentSettings';

const commands = vi.hoisted(() => ({
  agentsGetServerStatus: vi.fn(),
  agentsListAgents: vi.fn(),
  agentsListCapabilities: vi.fn(),
  getRpcStatus: vi.fn(),
}));

const addError = vi.hoisted(() => vi.fn());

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
      capabilities: ['wallet.get_coins'],
      walletScope: { kind: 'allWallets' },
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
});
