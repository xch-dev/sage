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

  it('shows the ID of an offer that could not be loaded', async () => {
    commands.getOffer.mockRejectedValue({ kind: 'internal', reason: 'Error' });
    await open(['1'.repeat(64)]);

    expect(rows()).toEqual(['11111111...11111111']);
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
