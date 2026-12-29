// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest';

const commands = vi.hoisted(() => ({
  getOffer: vi.fn(),
  networkConfig: vi.fn(),
  submitOfferToSplash: vi.fn(),
}));
const network = vi.hoisted(() => ({ network: 'mainnet', isTestnet: false }));

vi.mock('@/bindings', () => ({ commands }));
const wallet = vi.hoisted(() => ({ isTransactionDisabled: false }));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => wallet }));
vi.mock('@/hooks/useNetwork', () => ({ useNetwork: () => network }));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { ticker: 'XCH', precision: 12 } } }),
}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));

import { SubmitToSplashDialog } from './SubmitToSplashDialog';

const NODE_URL = 'http://localhost:4000';
const REMOTE_URL = 'http://192.168.1.20:4000';
const onOpenChange = vi.fn();

async function open(offerIds: string[], skippedCount?: number) {
  render(
    <I18nProvider i18n={i18n}>
      <SubmitToSplashDialog
        open
        onOpenChange={onOpenChange}
        offerIds={offerIds}
        skippedCount={skippedCount}
      />
    </I18nProvider>,
  );
  await act(async () => undefined);
}

/** A saved offer of 2 of a token named after its id, for 3 XCH. */
function record(offerId: string) {
  const token = (name: string, precision: number, amount: number) => ({
    asset: { kind: 'token', ticker: name, name, precision },
    amount,
    royalty: 0,
  });
  return {
    offer_id: offerId,
    summary: {
      maker: [token(offerId.toUpperCase(), 3, 2000)],
      taker: [token('XCH', 12, 3e12)],
    },
  };
}

/** A saved partial offer of 2 of a token for 3 XCH, or what's left of it. */
function partialRecord(offerId: string, overrides: object = {}) {
  const { summary } = record(offerId);
  return {
    offer_id: offerId,
    summary: {
      ...summary,
      partial: {
        is_verified: true,
        total_offered_amount: 2000,
        remaining_offered_amount: 2000,
        filled_offered_amount: 0,
        filled_requested_amount: 0,
        remaining_requested_amount: 3e12,
        min_requested_amount: 5e11,
        required_fee: 0,
        ...overrides,
      },
    },
  };
}

function button(name: string) {
  return screen.getByRole<HTMLButtonElement>('button', { name });
}

async function click(name: string) {
  await act(async () => {
    fireEvent.click(button(name));
  });
}

function rows() {
  return screen.getAllByRole('listitem').map((row) => row.textContent);
}

function submittedIds() {
  return commands.submitOfferToSplash.mock.calls.map(([req]) => req.offer_id);
}

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

beforeEach(() => {
  network.network = 'mainnet';
  network.isTestnet = false;
  wallet.isTransactionDisabled = false;
  commands.networkConfig.mockResolvedValue({ splash_node_url: NODE_URL });
  commands.submitOfferToSplash.mockResolvedValue({});
  commands.getOffer.mockImplementation(async ({ offer_id }) => ({
    offer: record(offer_id),
  }));
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

describe('SubmitToSplashDialog', () => {
  it('says where the offer goes, and sends nothing until it is confirmed', async () => {
    await open(['a']);

    expect(screen.getByText(NODE_URL)).toBeDefined();
    expect(screen.getByText('2 A for 3 XCH')).toBeDefined();
    expect(screen.getByText(/makes the offer public/)).toBeDefined();
    expect(screen.queryByText(/--testnet/)).toBeNull();
    expect(commands.submitOfferToSplash).not.toHaveBeenCalled();

    await click('Submit to Splash');

    expect(commands.submitOfferToSplash.mock.calls).toEqual([
      [{ offer_id: 'a', node_url: NODE_URL }],
    ]);
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
    expect(screen.queryByRole('button', { name: /Submit/ })).toBeNull();
  });

  it.each([[['a']], [['a', 'b']]])(
    'warns that a remote node is not encrypted before submitting %j',
    async (offerIds) => {
      commands.networkConfig.mockResolvedValue({ splash_node_url: REMOTE_URL });
      await open(offerIds);

      expect(screen.getByRole('note').textContent).toMatch(/isn't encrypted/);
      expect(screen.getByText(/public/)).toBeDefined();
      expect(screen.queryByRole('button', { name: 'Submit to Splash' })).toBe(
        null,
      );
      expect(commands.submitOfferToSplash).not.toHaveBeenCalled();

      await click('Submit Unencrypted');

      expect(commands.submitOfferToSplash.mock.calls).toEqual(
        offerIds.map((offer_id) => [{ offer_id, node_url: REMOTE_URL }]),
      );
      expect(screen.queryByRole('note')).toBeNull();
    },
  );

  it('still warns when submitting to a remote node again', async () => {
    commands.networkConfig.mockResolvedValue({ splash_node_url: REMOTE_URL });
    commands.submitOfferToSplash.mockRejectedValueOnce({
      kind: 'internal',
      reason: 'No answer',
    });
    await open(['a']);
    await click('Submit Unencrypted');

    expect(screen.getByRole('alert').textContent).toBe('No answer');
    expect(screen.getByRole('note')).toBeDefined();
    await click('Submit Unencrypted');
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
  });

  it.each(['fails', 'is stopped'])(
    'keeps the address and its warning for the rest of a batch that %s',
    async (how) => {
      commands.networkConfig.mockResolvedValue({ splash_node_url: REMOTE_URL });
      let resolve: () => void = () => undefined;
      let reject: (error: object) => void = () => undefined;
      commands.submitOfferToSplash
        .mockResolvedValueOnce({})
        .mockReturnValueOnce(
          new Promise<void>((...settle) => ([resolve, reject] = settle)),
        );
      await open(['a', 'b', 'c']);
      // The address is changed in Settings meanwhile.
      commands.networkConfig.mockResolvedValue({ splash_node_url: NODE_URL });
      await click('Submit Unencrypted');
      expect(screen.getByRole('note')).toBeDefined();

      if (how === 'fails') {
        await act(async () => reject({ kind: 'internal', reason: 'Error' }));
      } else {
        await click('Stop');
        await act(async () => resolve());
      }

      expect(screen.getByText(REMOTE_URL)).toBeDefined();
      expect(
        button('Submit Unencrypted').getAttribute('aria-describedby'),
      ).toBe(screen.getByRole('note').id);
      await click('Submit Unencrypted');

      expect(screen.getByText('Submitted to Splash')).toBeDefined();
      expect(new Set(submittedIds())).toEqual(new Set(['a', 'b', 'c']));
      for (const [req] of commands.submitOfferToSplash.mock.calls) {
        expect(req.node_url).toBe(REMOTE_URL);
      }
    },
  );

  it.each([NODE_URL, 'http://[::1]:4000', 'https://splash.example.com'])(
    'does not warn about encryption for %s',
    async (url) => {
      commands.networkConfig.mockResolvedValue({ splash_node_url: url });
      await open(['a']);

      expect(screen.queryByRole('note')).toBeNull();
      expect(button('Submit to Splash').disabled).toBe(false);
    },
  );

  it('sends nothing when it is cancelled', async () => {
    await open(['a']);
    await click('Cancel');

    expect(onOpenChange).toHaveBeenCalledWith(false);
    expect(commands.submitOfferToSplash).not.toHaveBeenCalled();
  });

  it('says that the node has to be on the testnet too', async () => {
    network.isTestnet = true;
    await open(['a']);

    expect(screen.getByText(/--testnet/)).toBeDefined();
  });

  it('cannot submit the offers of a network that Splash does not have', async () => {
    network.network = 'unknown';
    await open(['a', 'b']);

    expect(screen.getByRole('alert').textContent).toMatch(/Splash only has/);
    expect(button('Submit to Splash').disabled).toBe(true);
  });

  it('submits once when it is clicked twice', async () => {
    let finish: () => void = () => undefined;
    commands.submitOfferToSplash.mockReturnValue(
      new Promise<void>((resolve) => (finish = resolve)),
    );
    await open(['a']);
    const submit = button('Submit to Splash');

    // Both clicks land before React can disable the button.
    act(() => {
      submit.click();
      submit.click();
    });

    expect(button('Submitting...').disabled).toBe(true);
    expect(button('Cancel').disabled).toBe(true);
    await act(async () => finish());
    expect(commands.submitOfferToSplash).toHaveBeenCalledTimes(1);
  });

  it('shows why it failed, and can be tried again', async () => {
    commands.submitOfferToSplash.mockRejectedValueOnce({
      kind: 'internal',
      reason: "Couldn't connect to the Splash node",
    });
    await open(['a']);
    await click('Submit to Splash');

    expect(screen.getByRole('alert').textContent).toBe(
      "Couldn't connect to the Splash node",
    );
    expect(screen.queryByText('Submitted to Splash')).toBeNull();

    await click('Try Again');

    expect(screen.getByText('Submitted to Splash')).toBeDefined();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('stops at a node that does not answer, and only retries what is left', async () => {
    commands.submitOfferToSplash
      .mockResolvedValueOnce({})
      .mockRejectedValueOnce({ kind: 'internal', reason: 'No answer' });
    await open(['a', 'b', 'c']);
    await click('Submit to Splash');

    expect(submittedIds()).toEqual(['a', 'b']);
    expect(screen.getByText('1 of 3 offers submitted')).toBeDefined();
    // Only this one may have been received.
    expect(screen.getByRole('alert').textContent).toBe(
      '2 B for 3 XCHNo answer',
    );

    commands.submitOfferToSplash.mockClear();
    await click('Try Again');

    expect(submittedIds()).toEqual(['b', 'c']);
    expect(screen.getByText('3 of 3 offers submitted')).toBeDefined();
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
  });

  it('carries on past an offer that is refused, and says which one', async () => {
    commands.submitOfferToSplash.mockImplementation(async ({ offer_id }) => {
      if (offer_id === 'b') throw { kind: 'api', reason: 'Refused' };
    });
    await open(['a', 'b', 'c']);
    await click('Submit to Splash');

    expect(submittedIds()).toEqual(['a', 'b', 'c']);
    expect(screen.getByText('2 of 3 offers submitted')).toBeDefined();
    expect(screen.getByRole('alert').textContent).toBe('2 B for 3 XCHRefused');
    expect(rows()).toEqual([
      '2 A for 3 XCHSubmitted',
      '2 B for 3 XCHNot submitted',
      '2 C for 3 XCHSubmitted',
    ]);
    expect(screen.getByText("Some offers weren't submitted")).toBeDefined();
    // It would only be refused again.
    expect(screen.queryByRole('button', { name: /Submit|Again/ })).toBeNull();
  });

  it('says that only one offer of a batch was accepted', async () => {
    commands.submitOfferToSplash.mockImplementation(async ({ offer_id }) => {
      if (offer_id === 'b') throw { kind: 'api', reason: 'Refused' };
    });
    await open(['a', 'b']);
    await click('Submit to Splash');

    expect(screen.getByText(/accepted 1 offer, to broadcast/)).toBeDefined();
  });

  it('does not claim that a refused offer was submitted', async () => {
    commands.submitOfferToSplash.mockRejectedValue({
      kind: 'api',
      reason: 'Refused',
    });
    await open(['a']);
    await click('Submit to Splash');

    expect(screen.getByRole('alert').textContent).toBe('Refused');
    expect(screen.getByText('Not submitted to Splash')).toBeDefined();
    expect(screen.queryByText(/accepted/)).toBeNull();
  });

  it('reports an error that is only a string', async () => {
    commands.submitOfferToSplash.mockRejectedValue('Command not allowed');
    await open(['a', 'b']);
    await click('Submit to Splash');

    expect(submittedIds()).toEqual(['a']);
    expect(screen.getByRole('alert').textContent).toBe(
      '2 A for 3 XCHCommand not allowed',
    );
  });

  it('cannot submit without knowing the node', async () => {
    commands.networkConfig.mockRejectedValue({
      kind: 'internal',
      reason: 'No config',
    });
    await open(['a']);

    expect(screen.getByRole('alert').textContent).toBe('No config');
    expect(button('Submit to Splash').disabled).toBe(true);
  });

  it('only says that offers can be cancelled if this wallet can', async () => {
    await open(['a']);
    expect(screen.getByText(/you can cancel the offer/)).toBeDefined();

    cleanup();
    wallet.isTransactionDisabled = true;
    await open(['a']);
    expect(screen.getByText(/this wallet can't cancel offers/)).toBeDefined();
    expect(screen.queryByText(/you can cancel/)).toBeNull();
  });

  it('starts over when it is opened again', async () => {
    const dialog = (isOpen: boolean, offerIds: string[]) => (
      <I18nProvider i18n={i18n}>
        <SubmitToSplashDialog
          open={isOpen}
          onOpenChange={onOpenChange}
          offerIds={offerIds}
        />
      </I18nProvider>
    );
    commands.submitOfferToSplash.mockRejectedValueOnce({
      kind: 'api',
      reason: 'Refused',
    });
    const { rerender } = render(dialog(true, ['a']));
    await act(async () => undefined);
    await click('Submit to Splash');
    expect(screen.getByText('Not submitted to Splash')).toBeDefined();

    commands.networkConfig.mockResolvedValue({ splash_node_url: 'https://b' });
    rerender(dialog(false, ['a']));
    await act(async () => rerender(dialog(true, ['b'])));

    expect(screen.getByText('https://b')).toBeDefined();
    expect(screen.getByText('2 B for 3 XCH')).toBeDefined();
    await click('Submit to Splash');
    expect(commands.submitOfferToSplash).toHaveBeenLastCalledWith({
      offer_id: 'b',
      node_url: 'https://b',
    });
  });

  it.each([[['a']], [['b', 'a', 'c']]])(
    'submits none of %j until it can say what they all trade',
    async (offerIds) => {
      commands.getOffer.mockImplementation(async ({ offer_id }) => {
        if (offer_id === 'a') throw { kind: 'internal', reason: 'Database' };
        return { offer: record(offer_id) };
      });
      await open(offerIds);

      // Loading it again can fail too.
      for (let attempt = 0; attempt < 2; attempt++) {
        expect(screen.getByRole('alert').textContent).toMatch(
          /be loaded.*Database/,
        );
        expect(button('Submit to Splash').disabled).toBe(true);
        await click('Submit to Splash');
        await click('Try Again');
      }
      expect(commands.submitOfferToSplash).not.toHaveBeenCalled();

      commands.getOffer.mockImplementation(async ({ offer_id }) => ({
        offer: record(offer_id),
      }));
      await click('Try Again');

      expect(screen.queryByRole('alert')).toBeNull();
      expect(rows()).toEqual(
        offerIds.map((id) => `2 ${id.toUpperCase()} for 3 XCH`),
      );
      expect(commands.submitOfferToSplash).not.toHaveBeenCalled();
      await click('Submit to Splash');
      expect(submittedIds()).toEqual(offerIds);
    },
  );

  it.each([
    [['a'], /^The offer isn't in this wallet anymore/],
    [['b', 'a'], /^Some of the offers aren't in this wallet anymore/],
  ])('submits none of %j when one is gone', async (offerIds, message) => {
    commands.getOffer.mockImplementation(async ({ offer_id }) => {
      if (offer_id === 'a') throw { kind: 'not_found', reason: 'Missing' };
      return { offer: record(offer_id) };
    });
    await open(offerIds);

    expect(screen.getByRole('alert').textContent).toMatch(message);
    // It would only be missing again.
    expect(screen.queryByRole('button', { name: 'Try Again' })).toBeNull();
    expect(button('Submit to Splash').disabled).toBe(true);
    await click('Submit to Splash');
    expect(commands.submitOfferToSplash).not.toHaveBeenCalled();
  });

  it.each([
    [null, null, 'Unknown (cccccccc...cccccccc)'],
    ['', '', 'Unknown (cccccccc...cccccccc)'],
    ['Token', '', 'Token'],
  ])(
    'identifies an asset with the name %j and ticker %j',
    async (name, ticker, expected) => {
      const offer = record('a');
      const { asset } = offer.summary.taker[0];
      const asset_id = 'c'.repeat(64);
      Object.assign(asset, { name, ticker, asset_id });
      commands.getOffer.mockResolvedValue({ offer });
      await open(['a']);

      expect(rows()).toEqual([`2 A for 3 ${expected}`]);
    },
  );

  it('includes offers that are added before it submits', async () => {
    const change = await openWith(['a']);
    await change(['a', 'b']);
    expect(rows()).toEqual(['2 A for 3 XCH', '2 B for 3 XCH']);

    await click('Submit to Splash');
    expect(submittedIds()).toEqual(['a', 'b']);
  });

  it('cannot submit while it loads the offers again', async () => {
    commands.getOffer.mockRejectedValueOnce({ kind: 'internal', reason: '' });
    await open(['a']);
    let load: (response: object) => void = () => undefined;
    commands.getOffer.mockReturnValueOnce(
      new Promise<object>((resolve) => (load = resolve)),
    );
    await click('Try Again');

    expect(button('Loading...').disabled).toBe(true);
    expect(button('Submit to Splash').disabled).toBe(true);
    await act(async () => load({ offer: record('a') }));
    expect(button('Submit to Splash').disabled).toBe(false);
  });

  /** Opens it, and returns a function that changes the offers it's for. */
  async function openWith(offerIds: string[]) {
    const dialog = (offerIds: string[]) => (
      <I18nProvider i18n={i18n}>
        <SubmitToSplashDialog
          open
          onOpenChange={onOpenChange}
          offerIds={offerIds}
        />
      </I18nProvider>
    );
    const { rerender } = render(dialog(offerIds));
    await act(async () => undefined);
    return (offerIds: string[]) =>
      act(async () => rerender(dialog([...offerIds])));
  }

  /** Makes the next lookups wait, and returns a function that finishes one. */
  function holdLookups() {
    const load: Record<string, (response: object) => void> = {};
    commands.getOffer.mockImplementation(
      ({ offer_id }) =>
        new Promise<object>((resolve) => (load[offer_id] = resolve)),
    );
    return (offerId: string) =>
      act(async () => load[offerId]({ offer: record(offerId) }));
  }

  it('shows what the offers trade again when they change', async () => {
    const change = await openWith(['a', 'b']);
    const finishLookup = holdLookups();
    await change(['b', 'c']);

    // The trade of the first one is known already, but not the other's.
    expect(rows()).toEqual(['2 B for 3 XCH', 'c']);
    expect(button('Submit to Splash').disabled).toBe(true);
    await click('Submit to Splash');
    expect(commands.submitOfferToSplash).not.toHaveBeenCalled();

    await finishLookup('b');
    await finishLookup('c');
    expect(rows()).toEqual(['2 B for 3 XCH', '2 C for 3 XCH']);
    await click('Submit to Splash');
    expect(submittedIds()).toEqual(['b', 'c']);
  });

  it('cannot submit a shorter list of offers until it is loaded', async () => {
    const change = await openWith(['a', 'b']);
    const finishLookup = holdLookups();
    await change(['a']);
    expect(button('Submit to Splash').disabled).toBe(true);

    await finishLookup('a');
    await click('Submit to Splash');
    expect(submittedIds()).toEqual(['a']);
  });

  it('does not call it a failure when it loads other offers after a retry', async () => {
    commands.getOffer.mockRejectedValueOnce({ kind: 'internal', reason: '' });
    const change = await openWith(['a']);
    await click('Try Again');
    expect(button('Submit to Splash').disabled).toBe(false);

    holdLookups();
    await change(['b']);
    expect(screen.queryByRole('alert')).toBeNull();
    expect(button('Submit to Splash').disabled).toBe(true);
  });

  it('ignores lookups that finish after the offers have changed', async () => {
    const finishLookup = holdLookups();
    const change = await openWith(['a']);
    await change(['b']);
    await finishLookup('a');

    expect(rows()).toEqual(['b']);
    expect(button('Submit to Splash').disabled).toBe(true);
    expect(screen.queryByRole('alert')).toBeNull();

    await change(['c']);
    await finishLookup('c');
    await finishLookup('b');
    expect(rows()).toEqual(['2 C for 3 XCH']);
    await click('Submit to Splash');
    expect(submittedIds()).toEqual(['c']);
  });

  it('keeps to the confirmed offers when they change while submitting', async () => {
    let finish: (error: object) => void = () => undefined;
    commands.submitOfferToSplash.mockReturnValueOnce(
      new Promise<void>((_, reject) => (finish = reject)),
    );
    const change = await openWith(['a', 'b']);
    await click('Submit to Splash');
    await change(['c']);
    await act(async () => finish({ kind: 'internal', reason: 'No answer' }));

    expect(rows()).toEqual(['2 A for 3 XCH', '2 B for 3 XCH']);
    await click('Try Again');
    expect(submittedIds()).toEqual(['a', 'a', 'b']);
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
  });

  it('shows the terms of a partial offer, and submits it', async () => {
    commands.getOffer.mockResolvedValue({ offer: partialRecord('a') });
    await open(['a']);

    expect(rows()).toEqual([
      '2 A for 3 XCHPartial offer. Smallest fill: 0.5 XCH.',
    ]);
    expect(screen.getByText(/needs Splash 0\.3\.0 or newer/).textContent).toBe(
      "A partial offer can be taken a part at a time, and needs Splash 0.3.0 or newer. Cancelling it returns only what hasn't been taken.",
    );

    await click('Submit to Splash');
    expect(submittedIds()).toEqual(['a']);
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
    expect(screen.queryByText(/needs Splash 0\.3\.0/)).toBeNull();
  });

  it('shows what is left of a partial offer rather than what it started with', async () => {
    commands.getOffer.mockResolvedValue({
      offer: partialRecord('a', {
        remaining_offered_amount: 1200,
        filled_offered_amount: 800,
        remaining_requested_amount: 1.8e12,
        required_fee: 1e9,
      }),
    });
    await open(['a']);

    expect(rows()).toEqual([
      "1.2 A for 1.8 XCHPartial offer, showing what's left (40% filled). Smallest fill: 0.5 XCH. Required fee per fill: 0.001 XCH.",
    ]);
  });

  it('submits partial offers along with others, and goes on if one is refused', async () => {
    commands.getOffer.mockImplementation(async ({ offer_id }) => ({
      offer: offer_id === 'b' ? partialRecord('b') : record(offer_id),
    }));
    commands.submitOfferToSplash.mockImplementation(async ({ offer_id }) => {
      if (offer_id === 'b') throw { kind: 'api', reason: 'Needs 0.3.0' };
      return {};
    });
    await open(['a', 'b', 'c']);

    expect(rows()).toEqual([
      '2 A for 3 XCH',
      '2 B for 3 XCHPartial offer. Smallest fill: 0.5 XCH.',
      '2 C for 3 XCH',
    ]);
    await click('Submit to Splash');

    expect(submittedIds()).toEqual(['a', 'b', 'c']);
    expect(screen.getByText('Needs 0.3.0')).toBeDefined();
    expect(screen.getByText('2 of 3 offers submitted')).toBeDefined();
  });

  it('says nothing about partial offers when there are none', async () => {
    await open(['a', 'b']);

    expect(screen.queryByText(/partial/i)).toBeNull();
  });

  it('does not say that a wallet that cannot cancel gets anything back', async () => {
    wallet.isTransactionDisabled = true;
    commands.getOffer.mockResolvedValue({ offer: partialRecord('a') });
    await open(['a']);

    expect(screen.getByText(/needs Splash 0\.3\.0 or newer/)).toBeDefined();
    expect(screen.queryByText(/Cancelling it returns/)).toBeNull();
  });

  it('says how many selected offers were left out', async () => {
    await open(['a'], 2);

    expect(screen.getByText(/^2 selected offers were left out/)).toBeDefined();
  });

  it('tells offers that trade the same things apart', async () => {
    const [first, second] = ['1', '2'].map((digit) => digit.repeat(64));
    commands.getOffer.mockImplementation(async ({ offer_id }) => ({
      offer: { ...record('nft'), offer_id },
    }));
    await open([first, second]);

    const [firstRow, secondRow] = rows();
    expect(firstRow).toMatch(/^2 NFT for 3 XCH \(1+\.\.\.1+\)$/);
    expect(secondRow).toMatch(/^2 NFT for 3 XCH \(2+\.\.\.2+\)$/);
  });

  it('cannot submit before it says what the offers trade', async () => {
    let load: (response: object) => void = () => undefined;
    commands.getOffer.mockReturnValue(
      new Promise<object>((resolve) => (load = resolve)),
    );
    await open(['a']);
    expect(button('Submit to Splash').disabled).toBe(true);

    await act(async () => load({ offer: record('a') }));
    expect(button('Submit to Splash').disabled).toBe(false);
  });

  it('stays open while submitting', async () => {
    commands.submitOfferToSplash.mockReturnValue(new Promise(() => undefined));
    await open(['a']);
    await click('Submit to Splash');
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });

    expect(onOpenChange).not.toHaveBeenCalled();
    expect(button('Close').disabled).toBe(true);
  });

  it('sends no more offers once it is gone', async () => {
    let finish: () => void = () => undefined;
    commands.submitOfferToSplash.mockReturnValueOnce(
      new Promise<void>((resolve) => (finish = resolve)),
    );
    await open(['a', 'b']);
    await click('Submit to Splash');
    cleanup();
    await act(async () => finish());

    expect(submittedIds()).toEqual(['a']);
  });

  it('can be stopped between offers', async () => {
    let finish: () => void = () => undefined;
    commands.submitOfferToSplash.mockReturnValueOnce(
      new Promise<void>((resolve) => (finish = resolve)),
    );
    await open(['a', 'b']);
    await click('Submit to Splash');
    await click('Stop');
    expect(button('Stopping...').disabled).toBe(true);
    await act(async () => finish());

    expect(submittedIds()).toEqual(['a']);
    expect(screen.getByText('1 of 2 offers submitted')).toBeDefined();
    expect(
      screen.getByText('Submit the remaining offers to Splash?'),
    ).toBeDefined();
    expect(rows()).toEqual(['2 A for 3 XCHSubmitted', '2 B for 3 XCH']);

    commands.submitOfferToSplash.mockReturnValueOnce(
      new Promise<void>((resolve) => (finish = resolve)),
    );
    await click('Submit to Splash');
    expect(button('Stop').disabled).toBe(false);
    await act(async () => finish());

    expect(submittedIds()).toEqual(['a', 'b']);
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
  });
});
