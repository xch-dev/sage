// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AgentApprovalView, AgentCapabilityView } from '@/bindings';
import { AgentApprovals } from './AgentApprovals';
import {
  PromptTurnProvider,
  usePromptTurn,
} from '@/contexts/PromptTurnContext';

i18n.loadAndActivate({ locale: 'en-US', messages: {} });

const host = vi.hoisted(() => ({
  waiting: [] as unknown[],
  changed: (): void => undefined,
  resolve: vi.fn(async (..._args: unknown[]): Promise<null> => null),
  pause: vi.fn(async (..._args: unknown[]): Promise<null> => null),
  setCovered: vi.fn(async (_covered: boolean) => null),
  attention: vi.fn(async () => undefined),
  runtimes: [] as unknown[],
}));

vi.mock('@/bindings', () => ({
  commands: {
    agentsListApprovals: async () => [...host.waiting],
    agentsResolveApproval: host.resolve,
    agentsSetPaused: host.pause,
    appsSetCovered: host.setCovered,
  },
}));
vi.mock('@/contexts/AppsContext', () => ({
  useApps: () => ({ runtimes: host.runtimes }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (_event: string, handler: () => void) => {
    host.changed = handler;
    return () => undefined;
  },
}));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ requestUserAttention: host.attention }),
  UserAttentionType: { Critical: 1 },
}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));

function request(
  overrides: Partial<AgentApprovalView> = {},
): AgentApprovalView {
  const now = Date.now();
  return {
    id: 'first',
    agentId: 'a',
    agentName: 'Helper',
    agentCreatedAtMs: now,
    agentNameShared: false,
    fingerprint: 1234,
    walletName: 'Alice',
    network: 'testnet11',
    body: { kind: 'signMessage', message: 'hello', publicKey: '0xab' },
    createdAtMs: now,
    expiresAtMs: now + 180_000,
    earlier: null,
    similarApprovedAtMs: null,
    ...overrides,
  };
}

function approvalWindow(visibility: 'Visible' | 'Hidden') {
  return {
    app: { common: { identity: { id: 'bridge-approval' } } },
    visibility,
  };
}

/** Stands in for a WalletConnect prompt. */
function WalletConnect({ id }: { id: string | null }) {
  return usePromptTurn('walletconnect', id) ? <div>WalletConnect</div> : null;
}

function tree(walletconnect: string | null) {
  return (
    <I18nProvider i18n={i18n}>
      <PromptTurnProvider>
        <WalletConnect id={walletconnect} />
        <AgentApprovals />
      </PromptTurnProvider>
    </I18nProvider>
  );
}

const settle = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));

async function show(
  waiting: AgentApprovalView[],
  walletconnect: string | null = null,
) {
  host.waiting = waiting;
  const view = render(tree(walletconnect));
  await settle();
  return view;
}

async function change(waiting: AgentApprovalView[]) {
  host.waiting = waiting;
  host.changed();
  await settle();
}

const button = (name: string) =>
  screen.getByRole<HTMLButtonElement>('button', { name });
const dialog = () => screen.queryByRole('dialog');

beforeEach(() => {
  vi.useFakeTimers();
  host.runtimes = [];
  host.resolve.mockImplementation(async (id) => {
    host.waiting = (host.waiting as AgentApprovalView[]).filter(
      (request) => request.id !== id,
    );
    return null;
  });
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  vi.useRealTimers();
});

describe("an agent's request", () => {
  it('says who asks, for which wallet, and labels their text', async () => {
    await show([request()]);

    const text = dialog()?.textContent;
    expect(text).toContain('AI agent');
    expect(text).toContain('Helper');
    expect(text).toContain('Alice');
    expect(text).toContain('1234');
    expect(text).toContain('testnet11');
    expect(text).toContain('Text from the agent');
    expect(text).not.toContain('(added');
  });

  it('shows when the agent was added if another has its name', async () => {
    await show([request({ agentNameShared: true })]);
    expect(dialog()?.textContent).toContain('(added');
  });

  it("can't be approved in its first second", async () => {
    const second = request({ id: 'second' });
    await show([request(), second]);
    expect(document.activeElement).toBe(button('Reject'));

    await settle(900);
    fireEvent.click(button('Approve'));
    expect(host.resolve).not.toHaveBeenCalled();

    await settle(200);
    fireEvent.click(button('Approve'));
    await settle();
    expect(host.resolve).toHaveBeenCalledExactlyOnceWith(
      'first',
      true,
      null,
      false,
    );

    // The next one starts over.
    expect(button('Approve').disabled).toBe(true);
    await settle(1100);
    expect(button('Approve').disabled).toBe(false);
  });

  it("can't be approved until the end of a long request is in view", async () => {
    const height = vi
      .spyOn(HTMLElement.prototype, 'scrollHeight', 'get')
      .mockReturnValue(500);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(200);
    try {
      await show([request()]);
      await settle(1100);
      expect(button('Approve').disabled).toBe(true);
      expect(dialog()?.textContent).toContain('There is more to read');

      const region = screen.getByRole('region', { name: 'What it asks for' });
      region.scrollTop = 100;
      fireEvent.scroll(region);
      expect(button('Approve').disabled).toBe(true);
      region.scrollTop = 300;
      fireEvent.scroll(region);
      expect(button('Approve').disabled).toBe(false);
      expect(dialog()?.textContent).not.toContain('There is more to read');
      // Who asks doesn't scroll away.
      expect(region.contains(screen.getByText('Network'))).toBe(false);
    } finally {
      height.mockRestore();
      vi.restoreAllMocks();
    }
  });

  it('is rejected by Escape, but not by a click outside', async () => {
    await show([request()]);

    fireEvent.pointerDown(document.body);
    fireEvent.click(document.body);
    await settle();
    expect(host.resolve).not.toHaveBeenCalled();

    fireEvent.keyDown(document.activeElement ?? document.body, {
      key: 'Escape',
    });
    await settle();
    expect(host.resolve).toHaveBeenCalledExactlyOnceWith(
      'first',
      false,
      null,
      false,
    );
    expect(dialog()).toBeNull();
  });

  it('sends the fee the user chose', async () => {
    await show([
      request({
        body: {
          kind: 'sendXch',
          summary: { address: 'txch1to', amount: '1', fee: '5' },
          ticker: 'TXCH',
        },
      }),
    ]);
    await settle(1100);
    fireEvent.change(screen.getByLabelText('Network fee'), {
      target: { value: '0.001' },
    });
    fireEvent.click(button('Approve'));
    await settle();

    expect(host.resolve).toHaveBeenCalledWith(
      'first',
      true,
      {
        kind: 'sendXch',
        response: { selectedFee: '1000000000', confirmedAddress: null },
      },
      false,
    );
  });

  it('shows what a partial offer needs, and blocks a revocable payment', async () => {
    const asset = {
      kind: 'xch',
      assetId: null,
      name: 'Testnet Chia',
      ticker: 'TXCH',
      precision: 12,
      precisionKnown: true,
      impersonatesXch: false,
      amount: '3',
      royalty: '0',
      total: '3',
    } as const;
    const summary = {
      offered: asset,
      requested: {
        ...asset,
        kind: 'cat',
        assetId: 'c5'.repeat(32),
        name: 'Spacebucks',
        ticker: 'SBX',
        precision: 3,
        amount: '10',
        total: '10',
      },
      requestedRevocationAddress: null as string | null,
      smallestFill: '4',
      requiredFee: null,
      fee: '0',
      feeTicker: 'TXCH',
      feePrecision: 12,
      expiresAtSecond: null,
    } as const;
    await show([request({ body: { kind: 'createPartialOffer', summary } })]);
    await settle(1100);
    expect(dialog()?.textContent).toContain('0.004 SBX');
    expect(dialog()?.textContent).toContain('locks your funds');
    expect(button('Approve').disabled).toBe(false);

    const revocable = { ...summary, requestedRevocationAddress: 'txch1issuer' };
    const body = { kind: 'createPartialOffer', summary: revocable } as const;
    await change([request({ id: 'revocable', body })]);
    await settle(1100);
    expect(dialog()?.textContent).toContain('txch1issuer');
    expect(button('Approve').disabled).toBe(true);
  });

  it('shows why an answer was refused, and keeps waiting', async () => {
    host.resolve.mockRejectedValue({ kind: 'api', reason: 'Not like this' });
    await show([request()]);
    await settle(1100);
    fireEvent.click(button('Approve'));
    await settle();

    expect(screen.getByRole('alert').textContent).toBe('Not like this');
    expect(button('Approve').disabled).toBe(false);
  });

  it('mentions what the user approved before', async () => {
    const ago = Date.now() - 125_000;
    await show([request({ similarApprovedAtMs: ago })]);
    expect(dialog()?.textContent).toContain('for this agent 2 minutes ago');

    const earlier = {
      finishedAtMs: ago,
      error: 'No peers',
      mayHaveBeenSent: false,
    };
    await change([request({ id: 'again', earlier })]);
    expect(dialog()?.textContent).not.toContain('may still have gone through');
    expect(dialog()?.textContent).toContain('No peers');

    const summary = { address: 'txch1to', amount: '1', fee: '0' };
    const body = { kind: 'sendXch', summary, ticker: 'TXCH' } as const;
    await change([request({ id: 'unsent', earlier, body })]);
    expect(dialog()?.textContent).not.toContain('may still have gone through');

    const sent = { ...earlier, mayHaveBeenSent: true };
    await change([request({ id: 'send', earlier: sent, body })]);
    expect(dialog()?.textContent).toContain('may still have gone through');
    expect(dialog()?.textContent).toContain('No peers');
  });

  it('shows the permissions it asks for, and what granting them means', async () => {
    const capability = {
      key: 'wallet.get_contacts',
      label: 'Read address book',
      description: 'Read the contacts.',
      externallyObservable: false,
      revealsSecrets: false,
      group: 'read',
      levels: ['readOnly', 'transact'],
    } satisfies AgentCapabilityView;
    await show([
      request({
        body: { kind: 'permissionGrants', capabilities: [capability] },
      }),
    ]);
    expect(dialog()?.textContent).toContain('Read address book');
    expect(dialog()?.textContent).toContain('Current wallet');
    expect(dialog()?.textContent).toContain('Current network');
    expect(dialog()?.textContent).toContain(
      'every wallet and network this agent can use',
    );
    expect(dialog()?.textContent).toContain(
      'until you remove them in Settings',
    );
    expect(dialog()?.textContent).toContain('the company that runs its AI');
    expect(dialog()?.textContent).not.toContain('without asking');

    await settle(1100);
    fireEvent.click(button('Approve'));
    await settle();
    expect(host.resolve).toHaveBeenCalledWith('first', true, null, false);
  });

  it('can pause the agent', async () => {
    await show([request()]);
    fireEvent.click(button('Reject and pause agent'));
    await settle();
    expect(host.pause).toHaveBeenCalledExactlyOnceWith('a', true);
    expect(host.resolve).not.toHaveBeenCalled();
  });

  it('asks for attention once while requests wait', async () => {
    await show([]);
    expect(host.attention).not.toHaveBeenCalled();

    await change([request()]);
    await change([request(), request({ id: 'second' })]);
    expect(host.attention).toHaveBeenCalledOnce();
  });
});

describe('turns', () => {
  it('hides apps before it shows, and shows them after', async () => {
    await show([]);
    let hidden = (): void => undefined;
    host.setCovered.mockImplementationOnce(
      () => new Promise((resolve) => (hidden = () => resolve(null))),
    );

    await change([request()]);
    expect(host.setCovered).toHaveBeenLastCalledWith(true);
    expect(dialog()).toBeNull();

    hidden();
    await settle();
    expect(dialog()).not.toBeNull();

    fireEvent.click(button('Reject'));
    await settle();
    expect(host.setCovered).toHaveBeenLastCalledWith(false);
  });

  it("isn't shown while apps can't be hidden, and tries again", async () => {
    await show([]);
    const logged = vi.spyOn(console, 'error').mockReturnValue(undefined);
    host.setCovered.mockRejectedValueOnce(new Error('no window'));
    await change([request()]);
    expect(dialog()).toBeNull();
    expect(logged).toHaveBeenCalledOnce();

    await settle(1000);
    expect(host.setCovered).toHaveBeenLastCalledWith(true);
    expect(dialog()).not.toBeNull();
    logged.mockRestore();
  });

  it('waits until apps are hidden again, even while they are being shown', async () => {
    await show([request()]);
    let shown = (): void => undefined;
    host.setCovered.mockImplementationOnce(
      () => new Promise<null>((resolve) => (shown = () => resolve(null))),
    );
    await change([]);
    await change([request({ id: 'second' })]);
    expect(dialog()).toBeNull();

    shown();
    await settle();
    expect(host.setCovered).toHaveBeenLastCalledWith(true);
    expect(dialog()).not.toBeNull();
  });

  it('waits for an app request that can be shown', async () => {
    host.runtimes = [approvalWindow('Visible')];
    const view = await show([request()]);
    expect(dialog()).toBeNull();
    expect(host.setCovered).not.toHaveBeenCalledWith(true);

    host.runtimes = [approvalWindow('Hidden')];
    view.rerender(tree(null));
    await settle();
    expect(dialog()).not.toBeNull();
  });

  it('is neither covered by WalletConnect nor covers it', async () => {
    const view = await show([request(), request({ id: 'second' })]);
    view.rerender(tree('w'));
    await settle();
    expect(dialog()).not.toBeNull();
    expect(screen.queryByText('WalletConnect')).toBeNull();

    fireEvent.click(button('Reject'));
    await settle();
    expect(dialog()).toBeNull();
    expect(screen.queryByText('WalletConnect')).not.toBeNull();

    view.rerender(tree(null));
    await settle();
    expect(dialog()).not.toBeNull();
  });
});
