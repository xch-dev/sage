// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { WalletConnectProvider } from './WalletConnectContext';

i18n.loadAndActivate({ locale: 'en-US', messages: {} });

type Handler = (arg: unknown) => unknown;

const wc = vi.hoisted(() => {
  const handlers = new Map<string, Set<Handler>>();
  const sessions: {
    topic: string;
    namespaces: Record<string, { accounts: string[] }>;
    peer: { metadata: { name: string } };
  }[] = [];

  const client = {
    on: (event: string, handler: Handler) => {
      const set = handlers.get(event) ?? new Set();
      set.add(handler);
      handlers.set(event, set);
    },
    off: (event: string, handler: Handler) => {
      handlers.get(event)?.delete(handler);
    },
    respond: vi.fn(async (_args: unknown) => undefined),
    approve: vi.fn(async (_args: unknown) => ({
      acknowledged: async () => undefined,
    })),
    reject: vi.fn(async (_args: unknown) => undefined),
    session: {
      getAll: () => [...sessions],
      get: (topic: string) => sessions.find((s) => s.topic === topic),
    },
    core: { pairing: { pair: vi.fn() } },
  };

  return { client, handlers, sessions };
});

const host = vi.hoisted(() => ({
  fingerprint: 1 as number | null,
  network: 'testnet',
  addError: vi.fn(),
  attention: vi.fn(async () => undefined),
  handleCommand: vi.fn(async (..._args: unknown[]) => 'handled'),
  walletError: null as Error | null,
  promptIfEnabled: async () => true,
  viewOffer: vi.fn(async (_args: unknown): Promise<unknown> => undefined),
  wallet: { wallet: { name: 'Alice', fingerprint: 1 }, isReadOnly: false },
}));

vi.mock('@walletconnect/sign-client', () => ({
  default: { init: () => Promise.resolve(wc.client) },
}));

vi.mock('@/bindings', () => ({
  events: { syncEvent: { listen: async () => () => undefined } },
  commands: {
    getWallet: async () => {
      if (host.walletError) throw host.walletError;
      return {
        wallet:
          host.fingerprint === null
            ? null
            : { name: 'Alice', fingerprint: host.fingerprint },
      };
    },
    getNetwork: async () => ({ kind: host.network }),
    viewOffer: (args: unknown) => host.viewOffer(args),
  },
}));

vi.mock('@/walletconnect/handler', () => ({
  handleCommand: (...args: unknown[]) => host.handleCommand(...args),
}));

vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => host.wallet,
}));

vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: host.addError }),
}));

vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: host.promptIfEnabled }),
}));

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));

vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ requestUserAttention: host.attention }),
  UserAttentionType: { Critical: 1 },
}));

vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));

// The offer's contents aren't what these tests are about, and showing them
// needs much more of the wallet.
vi.mock('@/components/OfferCard', () => ({ OfferCard: () => <div /> }));

let nextId = 1;

function request(method: string, params: unknown, topic = 'session-a') {
  return {
    id: nextId++,
    topic,
    params: { chainId: 'chia:testnet', request: { method, params } },
    verifyContext: {},
  };
}

function signMessage(topic?: string) {
  return request(
    'chip0002_signMessage',
    { message: 'hello', publicKey: 'aa' },
    topic,
  );
}

function proposal(requiredChains: string[] = []) {
  const id = nextId++;

  return {
    id,
    params: {
      id,
      pairingTopic: 'pairing',
      expiryTimestamp: 0,
      relays: [],
      proposer: {
        publicKey: 'key',
        metadata: {
          name: 'Test dApp',
          description: '',
          url: 'https://example.com',
          icons: [],
        },
      },
      requiredNamespaces:
        requiredChains.length > 0
          ? { chia: { chains: requiredChains, methods: [], events: [] } }
          : {},
      optionalNamespaces: {
        chia: {
          chains: ['chia:testnet', 'chia:mainnet'],
          methods: ['chia_getAddress', 'chip0002_signMessage'],
          events: [],
        },
      },
    },
    verifyContext: {
      verified: { origin: '', validation: 'UNKNOWN', verifyUrl: '' },
    },
  };
}

async function emit(event: string, arg: unknown) {
  await act(async () => {
    for (const handler of wc.handlers.get(event) ?? []) {
      await handler(arg);
    }
  });
}

function responses() {
  return wc.client.respond.mock.calls.map(
    ([args]) =>
      (args as { response: { id: number; result?: unknown; error?: unknown } })
        .response,
  );
}

async function renderProvider() {
  render(
    <I18nProvider i18n={i18n}>
      <WalletConnectProvider>
        <div />
      </WalletConnectProvider>
    </I18nProvider>,
  );

  await waitFor(() => expect(wc.handlers.get('session_request')?.size).toBe(1));
}

beforeEach(() => {
  wc.sessions.splice(0, wc.sessions.length, {
    topic: 'session-a',
    namespaces: { chia: { accounts: ['chia:testnet:1'] } },
    peer: { metadata: { name: 'Test dApp' } },
  });
  host.fingerprint = 1;
  host.network = 'testnet';
  host.walletError = null;
});

afterEach(() => {
  cleanup();
  wc.handlers.clear();
  vi.clearAllMocks();
});

describe('WalletConnectProvider requests', () => {
  it('answers a request from a session for the active wallet', async () => {
    await renderProvider();
    const req = request('chia_getAddress', {});

    await emit('session_request', req);

    await waitFor(() =>
      expect(responses()).toEqual([
        { id: req.id, jsonrpc: '2.0', result: 'handled' },
      ]),
    );
  });

  it('refuses a session for another wallet or network without running it', async () => {
    await renderProvider();

    host.fingerprint = 2;
    const otherWallet = request('chia_getAddress', {});
    await emit('session_request', otherWallet);

    host.fingerprint = 1;
    host.network = 'mainnet';
    const otherNetwork = signMessage();
    await emit('session_request', otherNetwork);

    expect(host.handleCommand).not.toHaveBeenCalled();
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(
      responses().map((r) => [r.id, (r.error as { code: number }).code]),
    ).toEqual([
      [otherWallet.id, 4100],
      [otherNetwork.id, 4100],
    ]);
  });

  it('answers a rejection with 4001, once, though the dialog also closes', async () => {
    await renderProvider();
    const req = signMessage();
    await emit('session_request', req);

    // Reject is inside the dialog's close, so both fire.
    fireEvent.click(await screen.findByRole('button', { name: 'Reject' }));

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(responses()).toEqual([
      {
        id: req.id,
        jsonrpc: '2.0',
        error: { code: 4001, message: 'User rejected the request' },
      },
    ]);
    expect(host.handleCommand).not.toHaveBeenCalled();
  });

  it('refuses an approved request when the wallet changed while it waited', async () => {
    await renderProvider();
    const req = signMessage();
    await emit('session_request', req);

    host.fingerprint = 2;
    fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));

    await waitFor(() => expect(responses()).toHaveLength(1));
    expect(host.handleCommand).not.toHaveBeenCalled();
    expect((responses()[0].error as { code: number }).code).toBe(4100);
    expect(host.addError).toHaveBeenCalled();
  });

  it('runs an approved request and answers with its result', async () => {
    await renderProvider();
    const req = signMessage();
    await emit('session_request', req);

    fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(host.handleCommand).toHaveBeenCalledTimes(1);
    expect(responses()).toEqual([
      { id: req.id, jsonrpc: '2.0', result: 'handled' },
    ]);
  });

  it('ignores a rejection while an approval runs', async () => {
    let finish: (value: string) => void = () => undefined;
    host.handleCommand.mockImplementationOnce(
      () =>
        new Promise<string>((resolve) => {
          finish = resolve;
        }),
    );
    await renderProvider();
    const req = signMessage();
    await emit('session_request', req);

    fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));
    await waitFor(() => expect(host.handleCommand).toHaveBeenCalled());
    fireEvent.click(screen.getByRole('button', { name: 'Reject' }));
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });

    // The prompt stays until the approval finishes, and nothing is answered.
    expect(screen.getByRole('dialog')).toBeTruthy();
    expect(responses()).toEqual([]);

    await act(async () => finish('signed'));

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(responses()).toEqual([
      { id: req.id, jsonrpc: '2.0', result: 'signed' },
    ]);
  });

  it('tells the user, not the site, when only the reply fails', async () => {
    await renderProvider();
    const req = signMessage();
    await emit('session_request', req);

    wc.client.respond.mockRejectedValueOnce(new Error('session gone'));
    fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));

    await waitFor(() => expect(host.addError).toHaveBeenCalledTimes(1));
    // Only the result was sent; no error followed it.
    expect(responses()).toEqual([
      { id: req.id, jsonrpc: '2.0', result: 'handled' },
    ]);
  });

  it('caps the prompts waiting per session and asks for attention once', async () => {
    await renderProvider();

    for (let i = 0; i < 3; i++) {
      await emit('session_request', signMessage());
    }
    const refused = signMessage();
    await emit('session_request', refused);

    expect(responses()).toEqual([
      expect.objectContaining({
        id: refused.id,
        error: expect.objectContaining({ code: -32005 }),
      }),
    ]);
    expect(host.attention).toHaveBeenCalledTimes(1);

    // Another session has its own allowance.
    wc.sessions.push({
      topic: 'session-b',
      namespaces: { chia: { accounts: ['chia:testnet:1'] } },
      peer: { metadata: { name: 'Other' } },
    });
    await emit('session_request', signMessage('session-b'));
    expect(responses()).toHaveLength(1);
  });

  it('answers a prompt whose wallet check fails at approval', async () => {
    await renderProvider();
    const req = signMessage();
    await emit('session_request', req);

    host.fingerprint = null;
    host.walletError = new Error('backend busy');
    fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(host.handleCommand).not.toHaveBeenCalled();
    expect(responses()).toEqual([
      {
        id: req.id,
        jsonrpc: '2.0',
        error: { code: 4001, message: 'backend busy' },
      },
    ]);
  });

  it("doesn't answer a prompt when asking for attention fails", async () => {
    await renderProvider();
    host.attention.mockRejectedValueOnce(new Error('no window'));

    await emit('session_request', signMessage());

    expect(await screen.findByRole('dialog')).toBeTruthy();
    expect(responses()).toEqual([]);
  });

  it('drops prompts from a session which ended', async () => {
    await renderProvider();
    await emit('session_request', signMessage());
    await screen.findByRole('dialog');

    wc.sessions.splice(0, wc.sessions.length);
    await emit('session_delete', { id: 1, topic: 'session-a' });

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(responses()).toEqual([]);
  });

  it('drops a prompt whose request expired', async () => {
    await renderProvider();
    const req = signMessage();
    await emit('session_request', req);
    await screen.findByRole('dialog');

    await emit('session_request_expire', { id: req.id });

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(responses()).toEqual([]);
  });
});

describe('WalletConnectProvider take offer requests', () => {
  function viewedOffer(
    status: string,
    expirationTimestamp: number | null,
  ): unknown {
    return {
      status,
      handle_nfts: [],
      offer: {
        fee: '0',
        maker: [],
        taker: [],
        expiration_height: null,
        expiration_timestamp: expirationTimestamp,
        partial: null,
      },
    };
  }

  const nowSeconds = () => Math.floor(Date.now() / 1000);

  it('can approve an offer that has not expired', async () => {
    host.viewOffer.mockResolvedValue(viewedOffer('active', nowSeconds() + 60));
    await renderProvider();
    await emit('session_request', request('chia_takeOffer', { offer: 'o' }));

    const approve = await screen.findByRole('button', { name: 'Approve' });
    await waitFor(() => expect(approve.hasAttribute('disabled')).toBe(false));
    expect(screen.queryByText('This offer has expired')).toBeNull();
  });

  it("can't approve an offer that was expired when it was shown", async () => {
    // Expired by height, so only the status says so.
    host.viewOffer.mockResolvedValue(viewedOffer('expired', null));
    await renderProvider();
    await emit('session_request', request('chia_takeOffer', { offer: 'o' }));

    await screen.findByText('This offer has expired');
    const approve = screen.getByRole('button', { name: 'Approve' });
    expect(approve.hasAttribute('disabled')).toBe(true);

    fireEvent.click(approve);
    expect(host.handleCommand).not.toHaveBeenCalled();
  });

  it("can't approve an offer that expires while the request waits", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });

    try {
      host.viewOffer.mockResolvedValue(
        viewedOffer('active', nowSeconds() + 60),
      );
      await renderProvider();
      await emit('session_request', request('chia_takeOffer', { offer: 'o' }));

      const approve = await screen.findByRole('button', { name: 'Approve' });
      await waitFor(() => expect(approve.hasAttribute('disabled')).toBe(false));

      await act(async () => {
        await vi.advanceTimersByTimeAsync(60_000);
      });

      expect(approve.hasAttribute('disabled')).toBe(true);
      screen.getByText('This offer has expired');

      fireEvent.click(approve);
      expect(host.handleCommand).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('WalletConnectProvider proposals', () => {
  it('asks before connecting, then approves the active wallet', async () => {
    await renderProvider();
    const prop = proposal();
    await emit('session_proposal', prop);

    expect(await screen.findByText('Test dApp')).toBeTruthy();
    expect(screen.getByText('https://example.com')).toBeTruthy();
    expect(wc.client.approve).not.toHaveBeenCalled();
    expect(host.attention).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));

    await waitFor(() => expect(wc.client.approve).toHaveBeenCalledTimes(1));
    expect(wc.client.approve).toHaveBeenCalledWith({
      id: prop.id,
      namespaces: {
        chia: {
          accounts: ['chia:testnet:1'],
          methods: ['chia_getAddress', 'chip0002_signMessage'],
          events: [],
        },
      },
    });
  });

  it('rejects a proposal the user rejects', async () => {
    await renderProvider();
    const prop = proposal();
    await emit('session_proposal', prop);

    fireEvent.click(await screen.findByRole('button', { name: 'Reject' }));

    await waitFor(() =>
      expect(wc.client.reject).toHaveBeenCalledWith({
        id: prop.id,
        reason: { code: 5000, message: 'User rejected.' },
      }),
    );
    expect(wc.client.reject).toHaveBeenCalledTimes(1);
    expect(wc.client.approve).not.toHaveBeenCalled();
  });

  it('rejects a proposal which arrives while a prompt is open', async () => {
    await renderProvider();
    await emit('session_request', signMessage());
    const prop = proposal();

    await emit('session_proposal', prop);

    expect(wc.client.reject).toHaveBeenCalledWith(
      expect.objectContaining({ id: prop.id }),
    );
    expect(screen.queryByText('Connect to a site')).toBeNull();
  });

  it('rejects a second proposal while the first is shown', async () => {
    await renderProvider();
    const first = proposal();
    const second = proposal();

    await emit('session_proposal', first);
    await emit('session_proposal', second);

    expect(wc.client.reject).toHaveBeenCalledTimes(1);
    expect(wc.client.reject).toHaveBeenCalledWith(
      expect.objectContaining({ id: second.id }),
    );
    expect(screen.getByText('Connect to a site')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));
    await waitFor(() =>
      expect(wc.client.approve).toHaveBeenCalledWith(
        expect.objectContaining({ id: first.id }),
      ),
    );
  });

  it('closes a proposal which expired', async () => {
    await renderProvider();
    const prop = proposal();
    await emit('session_proposal', prop);
    await screen.findByText('Connect to a site');

    await emit('proposal_expire', { id: prop.id });

    await waitFor(() =>
      expect(screen.queryByText('Connect to a site')).toBeNull(),
    );
    expect(wc.client.reject).not.toHaveBeenCalled();
  });

  it('rejects a proposal for another network, required or optional', async () => {
    await renderProvider();
    const optional = proposal();
    optional.params.optionalNamespaces.chia.chains = ['chia:mainnet'];
    await emit('session_proposal', optional);
    expect(wc.client.reject).toHaveBeenCalledWith(
      expect.objectContaining({ id: optional.id }),
    );

    const prop = proposal(['chia:mainnet']);

    await emit('session_proposal', prop);

    expect(wc.client.reject).toHaveBeenCalledWith(
      expect.objectContaining({ id: prop.id }),
    );
    expect(screen.queryByText('Connect to a site')).toBeNull();
  });

  it('tells the site when approving fails', async () => {
    await renderProvider();
    const prop = proposal();
    await emit('session_proposal', prop);

    wc.client.approve.mockRejectedValueOnce(new Error('relay down'));
    fireEvent.click(await screen.findByRole('button', { name: 'Connect' }));

    await waitFor(() =>
      expect(wc.client.reject).toHaveBeenCalledWith({
        id: prop.id,
        reason: { code: 4001, message: 'relay down' },
      }),
    );
  });
});
