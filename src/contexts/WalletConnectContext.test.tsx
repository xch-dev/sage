// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { toAddress } from '@/lib/utils';
import { defaultState, useWalletState } from '@/state';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LookupAddressContacts } from '@/bindings';
import { addressContacts } from '@/lib/addressContacts';
import { bech32m } from 'bech32';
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
  getToken: vi.fn(async (_args: unknown): Promise<unknown> => undefined),
  viewCoinSpends: vi.fn(async (_args: unknown): Promise<unknown> => undefined),
  wallet: {
    wallet: { name: 'Alice', fingerprint: 1 },
    isReadOnly: false,
    isVault: false,
  },
  vault: null as unknown,
  summary: undefined as unknown,
  offer: { maker: [], taker: [], partial: null } as unknown,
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
    viewCoinSpends: (args: unknown) => host.viewCoinSpends(args),
    getOffer: async () => ({ offer: null }),
    lookupAddressContacts: async ({ addresses }: LookupAddressContacts) => ({
      results: addresses.map((address) => ({
        address,
        contacts: [{ id: 1, name: 'Bob', kind: 'address', address }],
      })),
    }),
    lookupAddressHandles: async () => ({ results: [] }),
    getToken: (args: unknown) => host.getToken(args),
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

vi.mock('@/contexts/VaultContext', () => ({
  useVault: () => ({ vault: host.vault }),
}));

vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: host.addError }),
}));

vi.mock('@/hooks/usePrices', () => ({
  usePrices: () => ({
    fiatCurrency: 'USD',
    getPriceInFiat: (assetId: string | null) => (assetId === null ? 2 : 0),
    getBalanceInFiat: (_assetId: string | null, amount: string) =>
      (Number(amount) * 2).toFixed(2),
  }),
}));

vi.mock('@/hooks/useFeeRates', () => ({ useFeeRates: () => null }));

vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: host.promptIfEnabled }),
}));

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));

vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ requestUserAttention: host.attention }),
  UserAttentionType: { Critical: 1 },
}));

vi.mock('@/components/HandleResolution', () => ({
  HandleResolution: ({ value }: { value: string }) => (
    <p>Resolution of {value}</p>
  ),
}));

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
  host.getToken.mockResolvedValue({ token: null });
  host.walletError = null;
  host.wallet.isVault = false;
  host.vault = null;
  host.summary = undefined;
  host.viewCoinSpends.mockImplementation(async () => ({
    summary: host.summary,
  }));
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

  it("can't sign coin spends before showing what they do", async () => {
    await renderProvider();
    const isDisabled = async () =>
      (
        await screen.findByRole<HTMLButtonElement>('button', {
          name: 'Approve',
        })
      ).disabled;

    let show: (value: unknown) => void = () => undefined;
    host.viewCoinSpends.mockReturnValueOnce(
      new Promise((resolve) => {
        show = resolve;
      }),
    );
    await emit(
      'session_request',
      request('chip0002_signCoinSpends', { coinSpends: [] }),
    );
    expect(await isDisabled()).toBe(true);

    await act(async () =>
      show({ summary: { fee: 0, declared_fee: 0, inputs: [] } }),
    );
    expect(screen.getByText('Network Fee')).toBeTruthy();
    expect(await isDisabled()).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: 'Reject' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

    host.viewCoinSpends.mockRejectedValueOnce(new Error('unreadable'));
    await emit(
      'session_request',
      request('chip0002_signCoinSpends', { coinSpends: [] }),
    );
    await waitFor(() => expect(host.addError).toHaveBeenCalledTimes(1));
    expect(await isDisabled()).toBe(true);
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

describe('WalletConnectProvider create offer requests', () => {
  const ISSUER = '07'.repeat(32);
  const address = toAddress(ISSUER, 'txch');

  beforeEach(() => {
    const { sync } = useWalletState.getState();
    useWalletState.setState({ sync: { ...sync, receive_address: address } });
  });

  async function requestOffer(assetId: string, hiddenPuzzleHash?: string) {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_createOffer', {
        offerAssets: [{ assetId: '', amount: 100 }],
        requestAssets: [{ assetId, amount: 5, hiddenPuzzleHash }],
      }),
    );
    const button = await screen.findByRole('button', { name: 'Approve' });
    await waitFor(() => expect(button).toHaveProperty('disabled', false));
    return button;
  }

  it.each([undefined, ISSUER])(
    'shows and signs the terms of a revocable token, given %s',
    async (given) => {
      host.getToken.mockResolvedValue({
        token: { revocation_address: address },
      });
      const button = await requestOffer('01'.repeat(32), given);
      await screen.findByText(/These assets can be taken back at any time/);
      expect(screen.getByText(address)).toBeTruthy();

      fireEvent.click(button);
      await waitFor(() => expect(host.handleCommand).toHaveBeenCalledTimes(1));
      expect(host.handleCommand.mock.calls[0][1]).toMatchObject({
        requestAssets: [{ hiddenPuzzleHash: ISSUER }],
      });
    },
  );

  it("doesn't warn about a token that isn't revocable", async () => {
    host.getToken.mockResolvedValue({ token: { revocation_address: null } });
    await requestOffer('01'.repeat(32));
    expect(screen.queryByText(/can be taken back/)).toBeNull();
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

describe('WalletConnectProvider transaction requests', () => {
  const CAT = 'ca'.repeat(32);
  const ADDRESS = bech32m.encode(
    'txch',
    bech32m.toWords(new Uint8Array(32).fill(1)),
  );

  beforeEach(() => {
    const { sync } = defaultState();
    useWalletState.setState({ sync: { ...sync, receive_address: ADDRESS } });
  });

  afterEach(() => {
    addressContacts.clear();
    useWalletState.setState(defaultState());
  });

  // Requests are shown outside the app's router, like here.
  async function openContact() {
    const labels = await screen.findAllByRole('button', {
      name: /^Contact: Bob/,
    });
    fireEvent.click(labels[0]);
    expect(
      await screen.findByText('Saved contact for this address'),
    ).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Open Contacts' })).toBeNull();
    expect(
      screen.getByRole('button', { name: 'Approve', hidden: true }),
    ).toBeTruthy();
  }

  it('shows what a site wants to send, to whom, and who is asking', async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_send', { amount: '1500000000000', address: ADDRESS }),
    );

    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toContain(
      'Test dApp is asking Alice to approve this.',
    );
    expect(dialog.textContent).toMatch(/You Send1\.5 \S+/);
    expect(screen.getByText('$3.00')).toBeTruthy();
    expect(screen.getByText(ADDRESS)).toBeTruthy();
  });

  it("shows a recipient's contact", async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_send', { amount: 1, address: ADDRESS }),
    );
    await openContact();
  });

  it('shows what a handle resolves to', async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_send', { amount: 1, address: '@alex' }),
    );
    expect(await screen.findByText('Resolution of @alex')).toBeTruthy();
  });

  it.each([
    ['\u202eppAd \u200bGood', 'ppAd Good is asking Alice'],
    ['\u200b\u2066 ', 'An unnamed site is asking Alice'],
  ])(
    "doesn't let a site's name hide who is asking (%j)",
    async (name, text) => {
      await renderProvider();
      const metadata = wc.sessions[0].peer.metadata;
      const original = metadata.name;
      metadata.name = name;
      try {
        await emit('session_request', signMessage());
        const dialog = await screen.findByRole('dialog');
        expect(dialog.textContent).toContain(text);
      } finally {
        metadata.name = original;
      }
    },
  );

  it("shows a token's own amount and its ID", async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_send', { amount: 1500, address: ADDRESS, assetId: CAT }),
    );

    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toContain('You Send1.5 CAT');
    expect(screen.getByText(CAT)).toBeTruthy();
    expect(screen.getByText(ADDRESS)).toBeTruthy();
    // Its price isn't known.
    expect(screen.queryByText(/\$/)).toBeNull();
  });

  it("lists the coins a site wants signed, without saying they're this wallet's", async () => {
    const summary = {
      fee: 0,
      declared_fee: 0,
      cost: null,
      handles: [],
      inputs: [
        {
          coin_id: 'their-coin',
          amount: 1000,
          address: 'txch1theirs',
          asset: { asset_id: CAT, kind: 'token', ticker: 'DUSD' },
          outputs: [
            {
              coin_id: 'output',
              amount: 1000,
              address: ADDRESS,
              receiving: false,
              burning: false,
            },
          ],
        },
      ],
    };
    host.viewCoinSpends.mockResolvedValueOnce({ summary });
    await renderProvider();
    await emit(
      'session_request',
      request('chip0002_signCoinSpends', { coinSpends: [] }),
    );

    expect(await screen.findByText('their-coin')).toBeTruthy();
    expect(screen.getByText('Sending')).toBeTruthy();
    expect(screen.queryByText('You Send')).toBeNull();
    expect(screen.queryByText('From')).toBeNull();
    await openContact();
  });
});

describe('WalletConnectProvider with a vault', () => {
  const EMPTY_SUMMARY = {
    fee: 0,
    declared_fee: 0,
    cost: null,
    handles: [],
    inputs: [],
  };

  beforeEach(() => {
    host.wallet.isVault = true;
    host.vault = { offer_mode: 'normal' };
    host.summary = EMPTY_SUMMARY;
  });

  const spends = () =>
    request('chip0002_signCoinSpends', {
      coinSpends: [
        {
          coin: { parent_coin_info: 'aa', puzzle_hash: 'bb', amount: 1 },
          puzzle_reveal: '01',
          solution: '80',
        },
      ],
    });

  it.each([
    () => signMessage(),
    () =>
      request('chia_signMessageByAddress', { message: 'hi', address: 'xch1' }),
  ])('refuses to sign messages, without asking', async (makeRequest) => {
    await renderProvider();
    const req = makeRequest();
    await emit('session_request', req);

    const message = expect.stringContaining("can't sign messages");
    expect(responses()).toEqual([
      expect.objectContaining({
        id: req.id,
        error: expect.objectContaining({ message }),
      }),
    ]);
    expect(host.addError).toHaveBeenCalledWith({
      kind: 'walletconnect',
      reason: message,
    });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(host.handleCommand).not.toHaveBeenCalled();
  });

  it("refuses a transaction that the vault won't sign, without asking", async () => {
    host.viewCoinSpends.mockRejectedValue({
      kind: 'api',
      reason: "It changes the vault's keys",
    });
    await renderProvider();
    const req = spends();
    await emit('session_request', req);

    expect(host.viewCoinSpends).toHaveBeenCalledWith(
      expect.objectContaining({ for_signing: true }),
    );
    expect(responses()).toEqual([
      expect.objectContaining({
        id: req.id,
        error: expect.objectContaining({
          message: "It changes the vault's keys",
        }),
      }),
    ]);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('asks about one that it can sign, and says what that ties up', async () => {
    await renderProvider();
    await emit('session_request', spends());

    expect(
      await screen.findByText(/The site decides when to submit this/),
    ).toBeTruthy();
    expect(responses()).toEqual([]);
  });

  it.each([
    [
      'chia_createOffer',
      { offerAssets: [], requestAssets: [{ assetId: '', amount: 5 }] },
    ],
    [
      'chia_createPartialOffer',
      {
        offerAsset: { assetId: '', amount: 5 },
        requestAsset: { assetId: 'a'.repeat(64), amount: 5 },
        isRevocable: false,
      },
    ],
  ])(
    "gives %s the expiration it shows if the site didn't",
    async (method, params) => {
      const before = Math.floor(Date.now() / 1000);
      await renderProvider();
      await emit('session_request', request(method, params));

      expect(
        await screen.findByText(/The site didn't set an expiration/),
      ).toBeTruthy();
      const approve = await screen.findByRole('button', { name: 'Approve' });
      await waitFor(() =>
        expect((approve as HTMLButtonElement).disabled).toBe(false),
      );
      await act(async () => {
        fireEvent.click(approve);
      });

      await waitFor(() => expect(host.handleCommand).toHaveBeenCalled());
      const { expiresAt } = host.handleCommand.mock.calls[0][1] as {
        expiresAt: number;
      };
      const week = 7 * 24 * 60 * 60;
      expect(expiresAt - before).toBeGreaterThanOrEqual(week);
      expect(expiresAt - before).toBeLessThan(week + 60);
    },
  );

  it("keeps the site's own expiration", async () => {
    await renderProvider();
    await emit(
      'session_request',
      request('chia_createOffer', {
        offerAssets: [],
        requestAssets: [],
        expiresAt: 4_000_000_000,
      }),
    );

    await screen.findByText('Expires');
    expect(screen.queryByText(/The site didn't set/)).toBeNull();
  });

  it('says so when an offer can only be taken later', async () => {
    host.vault = { offer_mode: 'coin_signed' };
    await renderProvider();
    await emit(
      'session_request',
      request('chia_createOffer', {
        offerAssets: [],
        requestAssets: [],
        fee: 10,
      }),
    );

    expect(
      await screen.findByText(/It can't be taken until that's confirmed/),
    ).toBeTruthy();
    expect(screen.getByText('Reservation fee')).toBeTruthy();
    expect(screen.getByText('0 XCH')).toBeTruthy();
  });

  it("warns about apps that don't support vaults before connecting", async () => {
    await renderProvider();
    await emit('session_proposal', proposal());

    expect(
      await screen.findByText("Some apps don't support vaults yet."),
    ).toBeTruthy();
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
    expect(screen.queryByText('Connect to a Site')).toBeNull();
  });

  it('says when a site has no name that can be seen', async () => {
    await renderProvider();
    const prop = proposal();
    prop.params.proposer.metadata.name = '\u200b\u3164';
    await emit('session_proposal', prop);
    expect(await screen.findByText('Unnamed site')).toBeTruthy();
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
    expect(screen.getByText('Connect to a Site')).toBeTruthy();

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
    await screen.findByText('Connect to a Site');

    await emit('proposal_expire', { id: prop.id });

    await waitFor(() =>
      expect(screen.queryByText('Connect to a Site')).toBeNull(),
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
    expect(screen.queryByText('Connect to a Site')).toBeNull();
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

  it.each(['coin_signed', 'not_used_yet'])(
    'shows the fixed reservation fee for a %s vault even with exact coins',
    async (offer_mode) => {
      host.wallet.isVault = true;
      host.vault = { offer_mode };
      await renderProvider();
      await emit(
        'session_request',
        request('chia_createOffer', { ...offer, preSplitFee: '5000000' }),
      );

      await screen.findByText('Reservation fee');
      expect(screen.queryByText(/Exact coins skip/)).toBeNull();
      expect(screen.getByText(/even if nobody takes the offer/)).toBeTruthy();
      expect(
        screen.getByText(/It can't be taken until that's confirmed/),
      ).toBeTruthy();
      await editFee(EDITED_FEE);
      expect(screen.getByText('Offer fee')).toBeTruthy();
      expect(screen.getByText('0.000005 XCH')).toBeTruthy();
      await approve();
      expect(approvedParams()).toMatchObject({
        fee: EDITED_FEE_MOJOS,
        preSplitFee: '5000000',
        expiresAt: expect.any(Number),
      });
      expect(host.handleCommand.mock.calls[0][2]).toMatchObject({
        reserveCoins: true,
      });
    },
  );

  it('keeps the fixed split fee and reviewed token terms when editing the offer fee', async () => {
    const issuer = '07'.repeat(32);
    const address = toAddress(issuer, 'txch');
    const { sync } = useWalletState.getState();
    useWalletState.setState({ sync: { ...sync, receive_address: address } });
    host.getToken.mockResolvedValue({ token: { revocation_address: address } });
    const asset = { assetId: '01'.repeat(32), amount: 50 };
    await renderProvider();
    await emit(
      'session_request',
      request('chia_createOffer', {
        ...offer,
        requestAssets: [asset],
        preSplitFee: '5000000',
      }),
    );

    await screen.findByText(/These assets can be taken back at any time/);
    expect(screen.getByText(address)).toBeTruthy();
    expect(screen.getByText(/Exact coins skip the split/)).toBeTruthy();
    await editFee(EDITED_FEE);
    expect(screen.getByText('0.000005 XCH')).toBeTruthy();
    await approve();
    expect(approvedParams()).toEqual({
      ...offer,
      requestAssets: [{ ...asset, hiddenPuzzleHash: issuer }],
      preSplitFee: '5000000',
      fee: EDITED_FEE_MOJOS,
    });
  });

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
