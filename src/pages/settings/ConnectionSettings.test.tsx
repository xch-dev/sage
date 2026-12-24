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
import { ConnectionSettings, RpcSettings } from './ConnectionSettings';

const commands = vi.hoisted(() => ({
  getRpcStatus: vi.fn(),
  getRpcRunOnStartup: vi.fn(),
  getRpcPort: vi.fn(),
  startRpcServer: vi.fn(),
  stopRpcServer: vi.fn(),
}));

const addError = vi.hoisted(() => vi.fn());

vi.mock('../../bindings', () => ({
  commands,
  events: { syncEvent: { listen: () => Promise.resolve(() => undefined) } },
}));

vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError }),
}));

vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: () => Promise.resolve(true) }),
}));

const sessions = vi.hoisted(() => ({ current: [] as unknown[] }));
vi.mock('@/hooks/useWalletConnect', () => ({
  useWalletConnect: () => ({ sessions: sessions.current }),
}));
vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: () => ({}),
}));
// Only the WalletConnect settings are shown on a phone.
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'ios' }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

const PORT_IN_USE =
  "The RPC server couldn't listen on port 9257: Address already in use (os error 48)";

function renderWith(status: RpcStatus) {
  commands.getRpcStatus.mockResolvedValue(status);
  render(
    <I18nProvider i18n={i18n}>
      <RpcSettings />
    </I18nProvider>,
  );
}

beforeEach(() => {
  // Without the status poll, the page has to refresh the status itself after a click.
  vi.spyOn(window, 'setInterval').mockReturnValue(0 as never);
  commands.getRpcRunOnStartup.mockResolvedValue(false);
  commands.getRpcPort.mockResolvedValue(9257);
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  vi.restoreAllMocks();
});

it("doesn't let a connected site's name hide what it is", () => {
  sessions.current = ['\u202eppAd', '\u200b'].map((name, topic) => ({
    topic,
    peer: { metadata: { name } },
  }));
  render(
    <I18nProvider i18n={i18n}>
      <ConnectionSettings />
    </I18nProvider>,
  );
  expect(screen.getByText('ppAd')).toBeTruthy();
  expect(screen.getByText('Unknown App')).toBeTruthy();
});

describe('RpcSettings', () => {
  it('shows why a server that should be running is stopped', async () => {
    renderWith({ running: false, error: PORT_IN_USE });

    expect(await screen.findByText(PORT_IN_USE)).toBeDefined();
    expect(screen.getByText('Stopped')).toBeDefined();
    expect(screen.getByRole('button', { name: 'Start' })).toBeDefined();
  });

  it('stays stopped when starting fails', async () => {
    commands.startRpcServer.mockRejectedValue({
      kind: 'internal',
      reason: PORT_IN_USE,
    });
    renderWith({ running: false, error: null });
    const start = await screen.findByRole('button', { name: 'Start' });

    commands.getRpcStatus.mockResolvedValue({
      running: false,
      error: PORT_IN_USE,
    });
    fireEvent.click(start);

    await waitFor(() => expect(addError).toHaveBeenCalled());
    expect(await screen.findByText(PORT_IN_USE)).toBeDefined();
    expect(screen.getByText('Stopped')).toBeDefined();
    expect(screen.queryByText('Running')).toBeNull();
  });

  it('shows the server as running once it starts', async () => {
    commands.startRpcServer.mockResolvedValue(null);
    renderWith({ running: false, error: null });
    const start = await screen.findByRole('button', { name: 'Start' });

    commands.getRpcStatus.mockResolvedValue({ running: true, error: null });
    fireEvent.click(start);

    expect(await screen.findByText('Running')).toBeDefined();
    expect(commands.startRpcServer).toHaveBeenCalledTimes(1);
  });

  it('hides an old error while the server is running', async () => {
    renderWith({ running: true, error: PORT_IN_USE });

    expect(await screen.findByText('Running')).toBeDefined();
    expect(screen.queryByText(PORT_IN_USE)).toBeNull();
  });
});
