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
import { RpcSettings, WalletConnectSettings } from './ConnectionSettings';

const commands = vi.hoisted(() => ({
  getRpcStatus: vi.fn(),
  getRpcRunOnStartup: vi.fn(),
  getRpcPort: vi.fn(),
  getRpcAccess: vi.fn(),
  setRpcAccess: vi.fn(),
  startRpcServer: vi.fn(),
  stopRpcServer: vi.fn(),
}));

const addError = vi.hoisted(() => vi.fn());
const pair = vi.hoisted(() => vi.fn());
const openInAppDeepLink = vi.hoisted(() => vi.fn());
const promptIfEnabled = vi.hoisted(() => vi.fn());

vi.mock('../../bindings', () => ({
  commands,
  events: { syncEvent: { listen: () => Promise.resolve(() => undefined) } },
}));

vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError }),
}));

vi.mock('@/hooks/useWalletConnect', () => ({
  useWalletConnect: () => ({ pair, sessions: [], connecting: false }),
}));

vi.mock('@/hooks/useDeepLink', () => ({ openInAppDeepLink }));

vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: () => ({}),
}));

vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled }),
}));

vi.mock('@tauri-apps/plugin-os', () => ({
  platform: () => 'macos',
}));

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
  commands.getRpcAccess.mockResolvedValue('full');
  promptIfEnabled.mockResolvedValue(true);
  // Radix's select needs these, which jsdom doesn't have.
  Element.prototype.hasPointerCapture = () => false;
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  vi.restoreAllMocks();
});

describe('WalletConnectSettings', () => {
  function connect(text: string) {
    render(
      <I18nProvider i18n={i18n}>
        <WalletConnectSettings />
      </I18nProvider>,
    );
    fireEvent.change(screen.getByPlaceholderText('WalletConnect URI'), {
      target: { value: text },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));
  }

  it('pairs with a plain wc: URI', () => {
    openInAppDeepLink.mockReturnValue(false);
    connect('wc:abc');
    expect(pair).toHaveBeenCalledExactlyOnceWith('wc:abc');
  });

  it('hands a typed sage: link to the link handler', () => {
    openInAppDeepLink.mockReturnValue(true);
    connect('sage:connect?uri=x');
    expect(openInAppDeepLink).toHaveBeenCalledWith('sage:connect?uri=x');
    expect(screen.getByPlaceholderText('WalletConnect URI')).toHaveProperty(
      'value',
      '',
    );
    expect(pair).not.toHaveBeenCalled();
  });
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

  async function choose(option: string) {
    const select = await screen.findByRole('combobox', { name: 'Access' });
    await waitFor(() => expect(select.textContent).toBe('Full access'));
    fireEvent.keyDown(select, { key: 'Enter' });
    fireEvent.keyDown(await screen.findByRole('option', { name: option }), {
      key: 'Enter',
    });
    return select;
  }

  it('saves the chosen access level', async () => {
    commands.setRpcAccess.mockResolvedValue(null);
    renderWith({ running: true, error: null });
    const select = await choose('Read-only');

    await waitFor(() => expect(select.textContent).toBe('Read-only'));
    expect(commands.setRpcAccess).toHaveBeenCalledWith('read_only');
    expect(screen.getByText(/can't make transactions/)).toBeDefined();
  });

  it('locks the selector through verification and saving', async () => {
    let verify!: (allowed: boolean) => void;
    let save!: () => void;
    promptIfEnabled.mockReturnValueOnce(
      new Promise<boolean>((resolve) => (verify = resolve)),
    );
    commands.setRpcAccess.mockReturnValueOnce(
      new Promise<void>((resolve) => (save = resolve)),
    );
    renderWith({ running: true, error: null });
    const select = await choose('Read-only');
    expect(select.hasAttribute('disabled')).toBe(true);
    expect(commands.setRpcAccess).not.toHaveBeenCalled();

    verify(true);
    await vi.waitFor(() => expect(commands.setRpcAccess).toHaveBeenCalled());
    expect(select.hasAttribute('disabled')).toBe(true);
    expect(select.textContent).toBe('Full access');

    save();
    await waitFor(() => expect(select.textContent).toBe('Read-only'));
    expect(select.hasAttribute('disabled')).toBe(false);
  });

  it('keeps the access level when saving it fails', async () => {
    commands.setRpcAccess.mockRejectedValue({ kind: 'internal', reason: 'x' });
    renderWith({ running: true, error: null });
    const select = await choose('Read-only');

    // Nothing on the page changes, and waitFor can't poll while setInterval is mocked.
    await vi.waitFor(() => expect(addError).toHaveBeenCalled());
    expect(select.textContent).toBe('Full access');
    expect(select.hasAttribute('disabled')).toBe(false);
  });

  it('keeps the access level when the user is not verified', async () => {
    promptIfEnabled.mockResolvedValue(false);
    renderWith({ running: true, error: null });
    const select = await choose('Read-only');

    await vi.waitFor(() => expect(select.hasAttribute('disabled')).toBe(false));
    expect(promptIfEnabled).toHaveBeenCalled();
    expect(commands.setRpcAccess).not.toHaveBeenCalled();
    expect(select.textContent).toBe('Full access');
  });

  it('hides an old error while the server is running', async () => {
    renderWith({ running: true, error: PORT_IN_USE });

    expect(await screen.findByText('Running')).toBeDefined();
    expect(screen.queryByText(PORT_IN_USE)).toBeNull();
  });
});
