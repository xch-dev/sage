// @vitest-environment jsdom

import { TransactionResponse, TransactionSummary } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ConfirmationDialog from './ConfirmationDialog';
import { TransactionReview } from './TransactionReview';

const host = vi.hoisted(() => ({
  getToken: vi.fn(),
  signCoinSpends: vi.fn(),
  submitTransaction: vi.fn(),
  addError: vi.fn(),
  wallet: {} as Record<string, unknown>,
  contacts: [] as { name: string; kind: string; resolution?: unknown }[],
}));

vi.mock('@/bindings', () => ({
  commands: {
    getToken: host.getToken,
    signCoinSpends: host.signCoinSpends,
    submitTransaction: host.submitTransaction,
  },
}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('react-toastify', () => ({ toast: { success: vi.fn() } }));
vi.mock('@/state', () => ({
  useWalletState: () => ({
    sync: { unit: { ticker: 'TXCH', precision: 12 } },
  }),
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: host.addError }),
}));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: async () => true }),
}));
vi.mock('@/hooks/usePrices', () => ({
  usePrices: () => ({ fiatCurrency: null }),
}));
vi.mock('@/hooks/useFeeRates', () => ({
  useFeeRates: () => ({ minimum_fee_per_cost: 1, tiers: [] }),
}));
vi.mock('@/hooks/useAddressContacts', () => ({
  useAddressContacts: (address: string | null) =>
    address === ALICE ? host.contacts : [],
}));
vi.mock('@/components/AddressLabels', () => ({ AddressLabels: () => null }));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => host.wallet }));

const ALICE = 'txch1alicealicealicealicealicealicealicealicealicealicealice';
const BOB = 'txch1bobbobbobbobbobbobbobbobbobbobbobbobbobbobbobbobbobbobbob';
const CAT_ID = 'ca'.repeat(32);
const xch = { asset_id: null, kind: 'token', name: 'Chia', ticker: 'TXCH' };
const cat = { asset_id: CAT_ID, kind: 'token', name: 'Dollar', ticker: 'TXCH' };

function output(address: string, amount: number, receiving = false) {
  return {
    coin_id: `${address}-${amount}`,
    amount,
    address,
    receiving,
    burning: false,
  };
}

function summary(
  overrides: Partial<Record<keyof TransactionSummary, unknown>> = {},
) {
  return {
    fee: 100_000_000,
    declared_fee: 100_000_000,
    cost: 10_000_000,
    handles: [],
    inputs: [
      {
        coin_id: 'input-coin',
        amount: 5e12,
        address: 'txch1own',
        asset: xch,
        outputs: [output(ALICE, 2.5e12), output('txch1own', 2.4999e12, true)],
      },
    ],
    ...overrides,
  } as unknown as TransactionSummary;
}

function spend(coin_id: string, asset: unknown, outputs: unknown[]) {
  return { coin_id, amount: 1, address: 'txch1own', asset, outputs };
}

function show(children: ReactNode) {
  return render(<I18nProvider i18n={i18n}>{children}</I18nProvider>);
}

function confirm(
  transaction = summary(),
  props: { showRecipientDetails?: boolean } = {},
) {
  const close = vi.fn();
  const onConfirm = vi.fn();
  show(
    <ConfirmationDialog
      response={
        { summary: transaction, coin_spends: [] } as TransactionResponse
      }
      close={close}
      onConfirm={onConfirm}
      {...props}
    />,
  );
  return { close, onConfirm };
}

i18n.loadAndActivate({ locale: 'en-US', messages: {} });

beforeEach(() => {
  host.wallet = {
    wallet: { name: 'Spending', emoji: null, fingerprint: 1 },
    isReadOnly: false,
    allowUnsigned: false,
  };
  host.contacts = [];
  host.getToken.mockResolvedValue({ token: { balance: '10000000000000' } });
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

describe('ConfirmationDialog', () => {
  it('shows what is sent, the whole address, the wallet, the fee and what is left', async () => {
    confirm();

    expect(
      screen.getByRole('heading', { name: 'Send 2.5 TXCH?' }),
    ).toBeTruthy();
    expect(screen.getByText(ALICE)).toBeTruthy();
    expect(screen.getByText('Spending')).toBeTruthy();
    expect(screen.getByText('0.0001 TXCH')).toBeTruthy();
    expect(screen.getByText('10 mojos per cost')).toBeTruthy();
    // 10 less the 2.5 that's sent and the fee.
    expect(await screen.findByText('7.4999 TXCH')).toBeTruthy();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('names the contact it goes to', () => {
    host.contacts = [{ name: 'Alex', kind: 'address' }];
    confirm();
    expect(
      screen.getByRole('heading', { name: 'Send 2.5 TXCH to Alex?' }),
    ).toBeTruthy();
    expect(screen.getByText(ALICE)).toBeTruthy();
  });

  it("doesn't name a contact whose handle may have moved", () => {
    host.contacts = [{ name: 'Alex', kind: 'handle', resolution: null }];
    confirm();
    expect(
      screen.getByRole('heading', { name: 'Send 2.5 TXCH?' }),
    ).toBeTruthy();
  });

  it("takes a token's own balance down, and not the fee", async () => {
    host.getToken.mockResolvedValue({ token: { balance: '7000' } });
    confirm(
      summary({
        inputs: [spend('cat-coin', cat, [output(ALICE, 2000)])],
      }),
    );
    expect(await screen.findByText('5 TXCH')).toBeTruthy();
    expect(host.getToken).toHaveBeenCalledWith({ asset_id: CAT_ID });
  });

  it("doesn't say what's left when the balance can't cover it", async () => {
    host.getToken.mockResolvedValue({ token: { balance: '1' } });
    confirm();
    await waitFor(() => expect(host.getToken).toHaveBeenCalled());
    await act(async () => undefined);
    expect(screen.queryByText(/have left/)).toBeNull();
  });

  it('shows which NFT is sent', () => {
    confirm(
      summary({
        inputs: [
          spend(
            'nft-coin',
            { asset_id: 'nft1abc', kind: 'nft', name: 'Cool cat' },
            [output(ALICE, 1)],
          ),
        ],
      }),
    );
    expect(
      screen.getByRole('heading', { name: 'Send Cool cat?' }),
    ).toBeTruthy();
    expect(screen.getByText('nft1abc')).toBeTruthy();
    expect(screen.getByText('You send · NFT')).toBeTruthy();
    expect(host.getToken).not.toHaveBeenCalled();
  });

  it('says when something is burned, instead of an address to copy', () => {
    confirm(
      summary({
        inputs: [
          spend('coin', xch, [{ ...output(ALICE, 1e12), burning: true }]),
        ],
      }),
    );
    expect(screen.getByText('Permanently Burned')).toBeTruthy();
    expect(screen.queryByText(ALICE)).toBeNull();
    expect(screen.queryByRole('button', { name: 'Copy address' })).toBeNull();
  });

  it('shows the ID of a token, which its name and ticker could disguise', () => {
    confirm(
      summary({
        inputs: [
          {
            coin_id: 'cat-coin',
            amount: 5000,
            address: 'txch1own',
            asset: cat,
            outputs: [output(ALICE, 2000), output(BOB, 3000)],
          },
        ],
      }),
    );
    expect(screen.getByText(CAT_ID)).toBeTruthy();
    expect(screen.getByText('To 2 recipients')).toBeTruthy();
    expect(screen.getByText(ALICE)).toBeTruthy();
    expect(screen.getByText(BOB)).toBeTruthy();
  });

  it('keeps the coins and raw data behind details', () => {
    confirm();
    expect(screen.queryByText('input-coin')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /^Details/ }));

    expect(screen.getByText('input-coin')).toBeTruthy();
    expect(screen.getByText('Transaction Output')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Copy JSON' })).toBeTruthy();
    expect(
      screen.getByRole('button', { name: 'Sign Transaction' }),
    ).toBeTruthy();
  });

  it('signs and submits only once confirmed', async () => {
    host.signCoinSpends.mockResolvedValue({
      spend_bundle: { aggregated_signature: 'signed' },
    });
    host.submitTransaction.mockResolvedValue({});
    const { close, onConfirm } = confirm();
    expect(host.signCoinSpends).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Send' }));

    await waitFor(() => expect(onConfirm).toHaveBeenCalledOnce());
    expect(host.submitTransaction).toHaveBeenCalledWith({
      spend_bundle: { coin_spends: [], aggregated_signature: 'signed' },
    });
    expect(close).toHaveBeenCalledOnce();
  });

  it('gives a cold wallet the raw data up front, and nothing to submit', () => {
    host.wallet = { ...host.wallet, isReadOnly: true, allowUnsigned: true };
    confirm();

    expect(screen.getByText(/Cold wallets cannot sign/)).toBeTruthy();
    expect(screen.getAllByRole('button', { name: 'Copy JSON' })).toHaveLength(
      1,
    );
    expect(
      screen.getByRole('button', { name: 'Submit' }).hasAttribute('disabled'),
    ).toBe(true);
  });

  it("doesn't call an action a send when the caller describes it instead", () => {
    confirm(summary(), { showRecipientDetails: false });
    expect(
      screen.getByRole('heading', { name: 'Confirm Transaction' }),
    ).toBeTruthy();
    expect(screen.queryByText('You send')).toBeNull();
    expect(host.getToken).not.toHaveBeenCalled();
    expect(screen.getByRole('button', { name: 'Submit' })).toBeTruthy();
  });
});

describe('TransactionReview', () => {
  function warnings(overrides: Parameters<typeof summary>[0]) {
    show(<TransactionReview summary={summary(overrides)} source='wallet' />);
    return screen.getAllByRole('alert').map((alert) => alert.textContent);
  }

  it('warns about a high fee', () => {
    expect(
      warnings({ fee: 2_000_000_000, declared_fee: 2_000_000_000 }),
    ).toEqual([expect.stringContaining('High Transaction Fee')]);
  });

  it('warns about a fee too low to be confirmed', () => {
    expect(warnings({ fee: 1000, declared_fee: 1000 })).toEqual([
      expect.stringContaining('may never be confirmed'),
    ]);
  });

  it('warns about a fee that was not declared', () => {
    expect(warnings({ declared_fee: 0 })).toEqual([
      expect.stringContaining('Undeclared Fee'),
    ]);
  });

  it.each([
    ['external', 1],
    ['wallet', 0],
  ] as const)(
    "warns about coins that aren't listed in an %s transaction",
    (source, count) => {
      show(
        <TransactionReview
          summary={summary({
            inputs: [...summary().inputs, spend('x', null, [])],
          })}
          source={source}
        />,
      );
      expect(screen.queryAllByText(/also spends 1 coin/)).toHaveLength(count);
    },
  );

  it('shows every handle with the address it resolves to', () => {
    show(
      <TransactionReview
        summary={summary({
          handles: [
            {
              handle: 'alex',
              address: ALICE,
              cached: false,
              updated_height: 9,
            },
          ],
        })}
        source='wallet'
        showSent={false}
      />,
    );
    expect(screen.getByText('@alex')).toBeTruthy();
    expect(screen.getByText(ALICE)).toBeTruthy();
    expect(screen.getByText('Last updated at height 9')).toBeTruthy();
  });

  it("lists the coins of someone else's transaction, and doesn't say this wallet pays", () => {
    show(<TransactionReview summary={summary()} source='external' />);
    expect(screen.getByText('input-coin')).toBeTruthy();
    expect(screen.getByText('Sending')).toBeTruthy();
    expect(screen.queryByText('Spending')).toBeNull();
    expect(host.getToken).not.toHaveBeenCalled();
  });
});
