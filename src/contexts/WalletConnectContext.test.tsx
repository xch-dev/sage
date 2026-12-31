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
import { useWalletConnect } from '@/hooks/useWalletConnect';
import {
  PAIRING_TIMEOUT_MS,
  WalletConnectContextType,
  WalletConnectProvider,
} from './WalletConnectContext';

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
  init: (): Promise<unknown> => Promise.resolve(wc.client),
  toastSuccess: vi.fn(),
  fingerprint: 1 as number | null,
  network: 'testnet',
  addError: vi.fn(),
  attention: vi.fn(async () => undefined),
  handleCommand: vi.fn(async (..._args: unknown[]) => 'handled'),
  walletError: null as Error | null,
  promptIfEnabled: async () => true,
  viewOffer: vi.fn(async (_args: unknown): Promise<unknown> => undefined),
  wallet: { wallet: { name: 'Alice', fingerprint: 1 }, isReadOnly: false },
  offer: { maker: [], taker: [], partial: null } as unknown,
}));

vi.mock('@walletconnect/sign-client', () => ({
  default: { init: () => host.init() },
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
    getOffer: async () => ({ offer: null }),
  },
}));

// The offer summary's own rendering isn't what these tests are about.
vi.mock('@/components/OfferCard', () => ({
  OfferCard: () => <div>Offer details</div>,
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

vi.mock('react-toastify', () => ({ toast: { success: host.toastSuccess } }));

vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));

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

let context: WalletConnectContextType;

function Consumer() {
  context = useWalletConnect();
  return null;
}

function renderConsumer() {
  render(
    <I18nProvider i18n={i18n}>
      <WalletConnectProvider>
        <Consumer />
      </WalletConnectProvider>
    </I18nProvider>,
  );
}

async function renderProvider() {
  renderConsumer();
  await waitFor(() => expect(wc.handlers.get('session_request')?.size).toBe(1));
}

beforeEach(() => {
  wc.sessions.splice(0, wc.sessions.length, {
    topic: 'session-a',
    namespaces: { chia: { accounts: ['chia:testnet:1'] } },
    peer: { metadata: { name: 'Test dApp' } },
  });
  host.init = () => Promise.resolve(wc.client);
  host.fingerprint = 1;
  host.network = 'testnet';
  host.walletError = null;
  host.offer = { maker: [], taker: [], partial: null };
  host.viewOffer.mockImplementation(async () => ({
    offer: host.offer,
    status: 'active',
    handle_nfts: [],
  }));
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

  it('keeps approval disabled when the wallet cannot verify a trade', async () => {
    host.viewOffer.mockRejectedValue({
      kind: 'invalid',
      reason: 'Unverified payment',
    });
    await renderProvider();
    await emit('session_request', request('chia_takeOffer', { offer: 'o' }));
    await screen.findByText(/Sage could not verify this offer/);
    expect(
      screen.getByRole('button', { name: 'Approve' }).hasAttribute('disabled'),
    ).toBe(true);
    expect(screen.queryByText('Loading offer details...')).toBeNull();
    expect(host.handleCommand).not.toHaveBeenCalled();
  });

  it('blocks a loaded NFT trade when the wallet reports a revocable CAT', async () => {
    const token = {
      asset: { kind: 'token', asset_id: 'cat', revocation_address: 'revoker' },
      amount: '1000',
      royalty: '0',
    };
    host.offer = {
      maker: [token, { asset: { kind: 'nft', asset_id: 'nft1example' } }],
      taker: [{ ...token, amount: '500' }],
      partial: null,
    };
    await renderProvider();
    await emit('session_request', request('chia_takeOffer', { offer: 'o' }));

    await screen.findByText('Offer details');
    const approve = screen.getByRole('button', { name: 'Approve' });
    expect(approve.hasAttribute('disabled')).toBe(true);
    fireEvent.click(approve);
    expect(host.handleCommand).not.toHaveBeenCalled();
  });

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
    expect(host.toastSuccess).not.toHaveBeenCalled();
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

    wc.client.approve.mockResolvedValueOnce({
      acknowledged: async () => {
        throw new Error('relay down');
      },
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Connect' }));

    await waitFor(() =>
      expect(wc.client.reject).toHaveBeenCalledWith({
        id: prop.id,
        reason: { code: 4001, message: 'relay down' },
      }),
    );
    expect(host.toastSuccess).not.toHaveBeenCalled();
  });
});

describe('WalletConnectProvider pairing', () => {
  const SECRET = 'b2'.repeat(32);
  const URI = `wc:${'a1'.repeat(32)}@2?relay-protocol=irn&symKey=${SECRET}`;
  const pairFn = wc.client.core.pairing.pair;
  const reasons = () =>
    host.addError.mock.calls.map(
      ([error]) => (error as Error & { reason: string }).reason,
    );

  // Starts pairing without waiting for it to end
  async function startPairing(uri = URI) {
    const ended = vi.fn();
    await act(async () => {
      void context.pair(uri).then(ended);
    });
    return ended;
  }

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('is connecting until the request is answered', async () => {
    await renderProvider();
    const ended = await startPairing();
    expect(pairFn).toHaveBeenCalledExactlyOnceWith({ uri: URI });
    expect(context.connecting).toBe(true);
    expect(ended).not.toHaveBeenCalled();

    await emit('session_proposal', proposal());
    expect(ended).toHaveBeenCalled();
    expect(wc.client.approve).not.toHaveBeenCalled();
    expect(context.connecting).toBe(true);

    fireEvent.click(await screen.findByRole('button', { name: 'Connect' }));
    await waitFor(() => expect(host.toastSuccess).toHaveBeenCalledTimes(1));
    expect(context.connecting).toBe(false);
    expect(host.addError).not.toHaveBeenCalled();
  });

  it('waits for WalletConnect to start and its events to be handled', async () => {
    let start: (client: unknown) => void = () => undefined;
    host.init = () => new Promise((resolve) => (start = resolve));
    pairFn.mockImplementationOnce(async () => {
      expect(wc.handlers.get('session_proposal')?.size).toBe(1);
    });
    renderConsumer();
    await startPairing();
    expect(context.connecting).toBe(true);
    expect(pairFn).not.toHaveBeenCalled();

    await act(async () => start(wc.client));
    expect(pairFn).toHaveBeenCalledTimes(1);
    expect(host.addError).not.toHaveBeenCalled();
  });

  it('stops waiting when no request arrives, and can pair again', async () => {
    await renderProvider();
    vi.useFakeTimers();
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const ended = await startPairing();
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS - 1));
    expect(ended).not.toHaveBeenCalled();
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(ended).toHaveBeenCalled();
    expect(context.connecting).toBe(false);
    expect(reasons()).toEqual([expect.stringContaining("didn't arrive")]);

    await startPairing();
    expect(pairFn).toHaveBeenCalledTimes(2);
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS - 1));
    expect(context.connecting).toBe(true);
  });

  it("doesn't pair late, once it has stopped waiting", async () => {
    let start: (client: unknown) => void = () => undefined;
    host.init = () => new Promise((resolve) => (start = resolve));
    vi.useFakeTimers();
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    renderConsumer();
    await startPairing();
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS));
    await act(async () => start(wc.client));
    expect(pairFn).not.toHaveBeenCalled();
    expect(host.addError).toHaveBeenCalledTimes(1);
  });

  it('reports no timeout after a request arrived', async () => {
    await renderProvider();
    vi.useFakeTimers();
    await startPairing();
    await emit('session_proposal', proposal());
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS * 2));
    expect(host.addError).not.toHaveBeenCalled();
  });

  it('pairs one at a time, also while a request is shown', async () => {
    await renderProvider();
    await startPairing();
    await startPairing();
    expect(pairFn).toHaveBeenCalledTimes(1);
    expect(context.connecting).toBe(true);

    await emit('session_proposal', proposal());
    await startPairing();
    expect(pairFn).toHaveBeenCalledTimes(1);
    expect(reasons()).toEqual([
      'Sage is already connecting to a site',
      'Sage is already connecting to a site',
    ]);
  });

  it('keeps the URI out of errors and logs, and explains a used one', async () => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    await renderProvider();
    pairFn.mockRejectedValueOnce(
      new Error(`Missing or invalid. pair() uri: ${URI}`),
    );
    await startPairing();
    pairFn.mockRejectedValueOnce(
      new Error('Pairing already exists: a1a1. Please try again.'),
    );
    await startPairing();

    expect(reasons()).toEqual([
      'Missing or invalid. pair() uri: …',
      expect.stringContaining('already used'),
    ]);
    expect(context.connecting).toBe(false);
    // String() rather than JSON, which drops an error's message
    expect(log).toHaveBeenCalledTimes(2);
    expect(log.mock.calls.flat().map(String).join()).not.toContain('b2b2');
  });

  it('refuses a request that comes after it stopped waiting', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    await renderProvider();
    vi.useFakeTimers();
    await startPairing();
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS));

    // It neither shows nor ends the wait for the next one
    await startPairing(`wc:${'c3'.repeat(32)}@2?relay-protocol=irn&symKey=1`);
    const late = proposal();
    late.params.pairingTopic = 'a1'.repeat(32);
    await emit('session_proposal', late);
    expect(wc.client.reject).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ id: late.id }),
    );
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(host.addError).toHaveBeenCalledTimes(1);
    expect(context.connecting).toBe(true);

    const next = proposal();
    next.params.pairingTopic = 'c3'.repeat(32);
    await emit('session_proposal', next);
    expect(screen.getByText('Connect to a site')).toBeTruthy();
  });

  it('accepts the request when the same URI is tried again', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    await renderProvider();
    vi.useFakeTimers();
    await startPairing();
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS));
    await startPairing();
    const again = proposal();
    again.params.pairingTopic = 'a1'.repeat(32);
    await emit('session_proposal', again);
    expect(screen.getByText('Connect to a site')).toBeTruthy();
  });

  it("doesn't refuse a retry because of a failed attempt's timer", async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    await renderProvider();
    vi.useFakeTimers();
    pairFn.mockRejectedValueOnce(new Error('offline'));
    await startPairing();
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    await startPairing();
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS - 5_000));
    const request = proposal();
    request.params.pairingTopic = 'a1'.repeat(32);
    await emit('session_proposal', request);
    expect(screen.getByText('Connect to a site')).toBeTruthy();
  });

  it('stops waiting when WalletConnect fails to start', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    host.init = () => Promise.reject(new Error('no storage'));
    vi.useFakeTimers();
    renderConsumer();
    await startPairing();
    await act(() => vi.advanceTimersByTimeAsync(PAIRING_TIMEOUT_MS));
    expect(host.addError).toHaveBeenCalledTimes(1);
    expect(context.connecting).toBe(false);
  });
});

describe('WalletConnectProvider fees', () => {
  // A fee typed into the dialog's footer, in XCH, and the same fee in mojos.
  const EDITED_FEE = '0.5';
  const EDITED_FEE_MOJOS = '500000000000';

  async function editFee(value: string) {
    fireEvent.click(await screen.findByRole('button', { name: 'Edit' }));
    const input = await screen.findByRole('textbox');
    fireEvent.change(input, { target: { value } });
    await waitFor(() => expect(input).toHaveProperty('value', value));
  }

  async function approve() {
    const button = await screen.findByRole('button', { name: 'Approve' });
    await waitFor(() => expect(button).toHaveProperty('disabled', false));
    fireEvent.click(button);
    await waitFor(() => expect(host.handleCommand).toHaveBeenCalledTimes(1));
  }

  function approvedParams() {
    return host.handleCommand.mock.calls[0][1] as Record<string, unknown>;
  }

  it('sends with the fee edited in the dialog', async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_send', { amount: 1000, fee: 10, address: 'txch1abc' }),
    );

    await editFee(EDITED_FEE);
    await approve();

    expect(approvedParams()).toEqual({
      amount: 1000,
      fee: EDITED_FEE_MOJOS,
      address: 'txch1abc',
    });
  });

  it("sends with the dApp's fee when the edit is reset", async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_send', { amount: 1000, fee: 10, address: 'txch1abc' }),
    );

    await editFee(EDITED_FEE);
    fireEvent.click(screen.getByRole('button', { name: 'Reset' }));
    await approve();

    expect(approvedParams()).toEqual({
      amount: 1000,
      fee: 10,
      address: 'txch1abc',
    });
  });

  const offer = {
    offerAssets: [{ assetId: '', amount: 1000 }],
    requestAssets: [{ assetId: 'aa', amount: 50 }],
    fee: 10,
  };

  it.each([
    [0, '0 XCH'],
    ['5000000', '0.000005 XCH'],
    ['18446744073709551615', '18,446,744.073709551615 XCH'],
  ] as const)(
    'keeps a fixed split fee of %s when editing the offer fee',
    async (preSplitFee, display) => {
      await renderProvider();
      await emit(
        'session_request',
        request('chia_createOffer', { ...offer, preSplitFee }),
      );
      await screen.findByText('Split fee, if needed');
      expect(screen.getByText(display)).toBeTruthy();
      expect(screen.getByText(/even if nobody takes the offer/)).toBeTruthy();
      await editFee(EDITED_FEE);
      expect(screen.getByText('Offer fee')).toBeTruthy();
      expect(screen.getByText(display)).toBeTruthy();
      await approve();
      expect(approvedParams()).toEqual({
        ...offer,
        fee: EDITED_FEE_MOJOS,
        preSplitFee,
      });
    },
  );

  it.each(['1e-500000', '1e500000', '0.1', '18446744073709551616'])(
    'rejects a malformed suggested fee of %s before opening an approval',
    async (fee) => {
      await renderProvider();
      const req = request('chia_createOffer', {
        ...offer,
        preSplitFee: 0,
        fee,
      });
      await emit('session_request', req);
      expect(responses()).toMatchObject([
        { id: req.id, error: { code: 4001 } },
      ]);
      expect(screen.queryByRole('dialog')).toBeNull();
      expect(host.handleCommand).not.toHaveBeenCalled();
    },
  );

  it('shows both fees in the same locale without losing a mojo', async () => {
    const language = vi
      .spyOn(navigator, 'language', 'get')
      .mockReturnValue('de-DE');
    try {
      await renderProvider();
      await emit(
        'session_request',
        request('chia_createOffer', {
          ...offer,
          fee: '100000000000000001',
          preSplitFee: '18446744073709551615',
        }),
      );
      await screen.findByText('Split fee, if needed');
      expect(screen.getByText('100.000,000000000001 XCH')).toBeTruthy();
      expect(screen.getByText('18.446.744,073709551615 XCH')).toBeTruthy();
    } finally {
      language.mockRestore();
    }
  });

  it('omits the split fee when no split was requested', async () => {
    await renderProvider();
    await emit('session_request', request('chia_createOffer', offer));
    await screen.findByRole('button', { name: 'Approve' });
    expect(screen.queryByText('Split fee, if needed')).toBeNull();
    await approve();
    expect(approvedParams()).toEqual(offer);
  });

  it('takes an offer with the fee edited in the dialog', async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_takeOffer', { offer: 'offer1abc', fee: 10 }),
    );

    await screen.findByText('Offer details');
    await editFee(EDITED_FEE);
    await approve();

    expect(approvedParams()).toEqual({
      offer: 'offer1abc',
      fee: EDITED_FEE_MOJOS,
    });
  });

  it('shows and takes a partial offer with the fee edited in the dialog', async () => {
    host.offer = {
      maker: [],
      taker: [],
      partial: {
        required_fee: 100_000_000_000,
        remaining_requested_amount: 5000,
      },
    };
    await renderProvider();
    await emit(
      'session_request',
      request('chia_takeOffer', { offer: 'offer1abc', fee: 10 }),
    );

    await screen.findByText('Offer details');
    await editFee(EDITED_FEE);

    // The required fee of 0.1 XCH is added to the fee edited in the footer.
    expect(
      await screen.findByText(/In total, you pay 0\.6 XCH in fees/),
    ).toBeTruthy();

    await approve();

    // The amount that's left is pinned when the offer is shown.
    expect(approvedParams()).toEqual({
      offer: 'offer1abc',
      fee: EDITED_FEE_MOJOS,
      amount: 5000,
    });
  });

  it('cancels an offer on chain with the fee edited in the dialog', async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_cancelOffer', { id: 'abc', fee: 10 }),
    );

    expect(await screen.findByText(/suggested by dApp/)).toBeTruthy();
    await editFee(EDITED_FEE);
    await approve();

    expect(approvedParams()).toEqual({ id: 'abc', fee: EDITED_FEE_MOJOS });
  });

  it('shows no fee for deleting an offer locally', async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_cancelOffer', { id: 'abc', offChain: true }),
    );

    await screen.findByRole('button', { name: 'Approve' });
    expect(screen.queryByRole('button', { name: 'Edit' })).toBeNull();
    expect(screen.queryByText(/suggested by dApp/)).toBeNull();
  });
});
