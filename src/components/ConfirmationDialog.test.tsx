// @vitest-environment jsdom

import {
  TakeOfferResponse,
  TransactionResponse,
  TransactionSummary,
} from '@/bindings';
import { loadCatalog } from '@/i18n';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { bech32m } from 'bech32';
import { ReactNode } from 'react';
import { toast } from 'react-toastify';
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
  writeText: vi.fn(),
  promptIfEnabled: vi.fn(),
  price: 0,
  sync: (): void => undefined,
}));

vi.mock('@/bindings', () => ({
  commands: {
    getToken: host.getToken,
    signCoinSpends: host.signCoinSpends,
    submitTransaction: host.submitTransaction,
  },
}));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({
  writeText: host.writeText,
}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('react-toastify', () => ({ toast: { success: vi.fn() } }));
vi.mock('@/state', async () => {
  const { useEffect, useReducer } = await import('react');
  const updates = new Set<() => void>();
  host.sync = () => updates.forEach((update) => update());
  return {
    useWalletState: () => {
      // Like the real one, every update reaches every component and makes a new unit.
      const [, update] = useReducer((count: number) => count + 1, 0);
      useEffect(() => {
        updates.add(update);
        return () => void updates.delete(update);
      }, []);
      return { sync: { unit: { ticker: 'TXCH', precision: 12 } } };
    },
  };
});
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: host.addError }),
}));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: host.promptIfEnabled }),
}));
vi.mock('@/hooks/usePrices', () => ({
  usePrices: () => ({
    fiatCurrency: host.price ? 'USD' : null,
    getPriceInFiat: () => host.price,
    getBalanceInFiat: (_: unknown, amount: string) =>
      (Number(amount) * host.price).toString(),
  }),
}));
vi.mock('@/hooks/useFeeRates', () => ({
  useFeeRates: () => ({ minimum_fee_per_cost: 1, tiers: [] }),
}));
vi.mock('@/hooks/useAddressContacts', () => ({
  useAddressContacts: (address: string | null) =>
    address === ALICE ? host.contacts : [],
}));
vi.mock('@/components/AddressLabels', () => ({
  AddressLabels: ({ address }: { address: string }) => (
    <p>Labels of {address}</p>
  ),
}));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => host.wallet }));

const address = (byte: number) =>
  bech32m.encode('txch', bech32m.toWords(new Uint8Array(32).fill(byte)), 100);
const ALICE = address(1);
const BOB = address(2);
const CAT_ID = 'ca'.repeat(32);
const COIN_SPENDS = [
  {
    coin: { parent_coin_info: '0xparent', puzzle_hash: '0xpuzzle', amount: 5 },
    puzzle_reveal: '0x01',
    solution: '0x02',
  },
];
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

function spend(
  coin_id: string,
  asset: unknown,
  outputs: unknown[],
  amount = 1,
) {
  return { coin_id, amount, address: 'txch1own', asset, outputs };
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
        {
          summary: transaction,
          coin_spends: COIN_SPENDS,
        } as TransactionResponse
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
  host.promptIfEnabled.mockResolvedValue(true);
  host.contacts = [];
  host.price = 0;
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
    expect(screen.getByText('Remaining Balance')).toBeTruthy();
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

  it("doesn't name anyone when it goes to more than one person", () => {
    host.contacts = [{ name: 'Alex', kind: 'address' }];
    confirm(
      summary({
        inputs: [spend('coin', xch, [output(ALICE, 2e12), output(BOB, 3e12)])],
      }),
    );
    expect(screen.getByRole('heading', { name: 'Send 5 TXCH?' })).toBeTruthy();
  });

  it("doesn't pick between two names for the same address", () => {
    host.contacts = [
      { name: 'Alex', kind: 'address' },
      { name: 'Sam', kind: 'address' },
    ];
    confirm();
    expect(
      screen.getByRole('heading', { name: 'Send 2.5 TXCH?' }),
    ).toBeTruthy();
  });

  it("doesn't put only one of several assets in the title", () => {
    confirm(
      summary({
        inputs: [
          spend('coin', xch, [output(ALICE, 1e12)]),
          spend('cat-coin', cat, [output(ALICE, 2000)]),
        ],
      }),
    );
    expect(
      screen.getByRole('heading', { name: 'Confirm Transaction' }),
    ).toBeTruthy();
    expect(screen.getAllByText('You Send')).toHaveLength(2);
  });

  it('shows who an address belongs to and what the amount is worth', () => {
    host.price = 10;
    confirm();
    expect(screen.getByText(`Labels of ${ALICE}`)).toBeTruthy();
    expect(screen.getByText('$25.00')).toBeTruthy();
  });

  it("keeps what's left while the wallet syncs", async () => {
    confirm();
    expect(await screen.findByText('7.4999 TXCH')).toBeTruthy();
    act(() => host.sync());
    expect(screen.getByText('7.4999 TXCH')).toBeTruthy();
    expect(host.getToken).toHaveBeenCalledOnce();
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
    expect(screen.queryByText(/Remaining Balance/)).toBeNull();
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
    expect(screen.getByText('You Send · NFT')).toBeTruthy();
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
    const outputs = screen
      .getByRole('heading', { name: 'Transaction Output' })
      .closest('section')?.textContent;
    expect(outputs).toContain('Fee0.0001 TXCH');
    expect(outputs).toContain(`2.5 TXCHLabels of ${ALICE}${ALICE}`);
    expect(outputs).toContain('2.4999 TXCHYou');
    expect(
      screen.getByRole('button', { name: 'Sign Transaction' }),
    ).toBeTruthy();

    const json = screen.getByRole('region', {
      name: 'Raw Data (JSON)',
    }).textContent;
    expect(json).toContain('"parent_coin_info": "0xparent"');
    fireEvent.click(screen.getByRole('button', { name: 'Copy JSON' }));
    expect(host.writeText).toHaveBeenCalledWith(json);
  });

  it.each(['Send', 'Sign Transaction'])(
    'discards a late %s signature after Cancel and reopening',
    async (action) => {
      let finish!: (value: unknown) => void;
      host.signCoinSpends.mockReturnValueOnce(
        new Promise((resolve) => {
          finish = resolve;
        }),
      );
      const response = {
        summary: summary(),
        coin_spends: COIN_SPENDS,
      } as TransactionResponse;
      const close = vi.fn();
      const dialog = (value: TransactionResponse | null) => (
        <I18nProvider i18n={i18n}>
          <ConfirmationDialog response={value} close={close} />
        </I18nProvider>
      );
      const { rerender } = render(dialog(response));
      if (action !== 'Send')
        fireEvent.click(screen.getByRole('button', { name: /^Details/ }));
      fireEvent.click(screen.getByRole('button', { name: action }));
      await waitFor(() => expect(host.signCoinSpends).toHaveBeenCalledOnce());
      expect(screen.getByRole('button', { name: 'Signing' })).toBeTruthy();
      fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
      expect(close).toHaveBeenCalledOnce();
      rerender(dialog(null));
      rerender(dialog({ ...response }));
      await act(async () =>
        finish({ spend_bundle: { aggregated_signature: 'cancelled' } }),
      );
      expect(host.submitTransaction).not.toHaveBeenCalled();
      expect(toast.success).not.toHaveBeenCalled();
      if (!screen.queryByRole('button', { name: 'Sign Transaction' }))
        fireEvent.click(screen.getByRole('button', { name: /^Details/ }));
      expect(
        screen.getByRole('button', { name: 'Sign Transaction' }),
      ).toBeTruthy();
    },
  );

  it('reports a failed submission even after leaving the page', async () => {
    let reject!: (reason: Error) => void;
    host.signCoinSpends.mockResolvedValue({
      spend_bundle: { aggregated_signature: 'signed' },
    });
    host.submitTransaction.mockReturnValueOnce(
      new Promise((_, fail) => {
        reject = fail;
      }),
    );
    const { close, onConfirm } = confirm();
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(host.submitTransaction).toHaveBeenCalledOnce());
    expect(screen.getByRole('button', { name: 'Submitting' })).toBeTruthy();
    cleanup();
    const error = new Error('Submission failed');
    await act(async () => reject(error));
    expect(host.addError).toHaveBeenCalledWith(error);
    expect(close).not.toHaveBeenCalled();
    expect(onConfirm).not.toHaveBeenCalled();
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
      spend_bundle: {
        coin_spends: COIN_SPENDS,
        aggregated_signature: 'signed',
      },
    });
    expect(close).toHaveBeenCalledOnce();
  });

  it("submits a transaction that's already signed as it is", async () => {
    host.submitTransaction.mockResolvedValue({});
    const spend_bundle = {
      coin_spends: COIN_SPENDS,
      aggregated_signature: 'signed by both',
    };
    show(
      <ConfirmationDialog
        response={
          { summary: summary(), spend_bundle } as unknown as TakeOfferResponse
        }
        close={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));

    await waitFor(() => expect(host.submitTransaction).toHaveBeenCalled());
    expect(host.submitTransaction).toHaveBeenCalledWith({ spend_bundle });
    expect(host.signCoinSpends).not.toHaveBeenCalled();
  });

  it('says so when nothing leaves the wallet', () => {
    confirm(
      summary({ inputs: [spend('coin', xch, [output(ALICE, 5e12, true)])] }),
    );
    expect(
      screen.getByText('No assets being sent to external recipients.'),
    ).toBeTruthy();
    expect(screen.queryByText('You Send')).toBeNull();
  });

  it('only says the raw data is copied when it is, and copies IDs whole', async () => {
    confirm();
    fireEvent.click(screen.getByRole('button', { name: 'Copy address' }));
    expect(host.writeText).toHaveBeenLastCalledWith(ALICE);

    fireEvent.click(screen.getByRole('button', { name: /^Details/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Copy coin ID' }));
    expect(host.writeText).toHaveBeenLastCalledWith('input-coin');

    // The button that was pressed says so, instead of a toast.
    expect(
      await screen.findAllByRole('button', { name: 'Copied' }),
    ).toHaveLength(2);
    expect(toast.success).not.toHaveBeenCalled();

    host.writeText.mockRejectedValue(new Error('No clipboard'));
    fireEvent.click(screen.getByRole('button', { name: 'Copy JSON' }));
    await waitFor(() => expect(host.addError).toHaveBeenCalledOnce());
    expect(screen.getByRole('button', { name: 'Copy JSON' })).toBeTruthy();

    host.writeText.mockResolvedValue(undefined);
    fireEvent.click(screen.getByRole('button', { name: 'Copy JSON' }));
    await waitFor(() =>
      expect(screen.queryByRole('button', { name: 'Copy JSON' })).toBeNull(),
    );
  });

  it('signs the raw data without submitting it, and only once', async () => {
    host.signCoinSpends.mockResolvedValue({
      spend_bundle: { aggregated_signature: 'signed' },
    });
    host.submitTransaction.mockResolvedValue({});
    confirm();
    fireEvent.click(screen.getByRole('button', { name: /^Details/ }));

    host.promptIfEnabled.mockResolvedValueOnce(false);
    fireEvent.click(screen.getByRole('button', { name: 'Sign Transaction' }));
    await act(async () => undefined);
    expect(host.signCoinSpends).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Copy JSON' }));
    expect(await screen.findByRole('button', { name: 'Copied' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Sign Transaction' }));
    expect(await screen.findByRole('button', { name: 'Signed' })).toBeTruthy();
    expect(
      screen.getByRole('region', { name: 'Raw Data (JSON)' }).textContent,
    ).toContain('"aggregated_signature": "signed"');
    // The unsigned data was copied, not what's shown now.
    expect(screen.getByRole('button', { name: 'Copy JSON' })).toBeTruthy();
    expect(host.submitTransaction).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(host.submitTransaction).toHaveBeenCalled());
    expect(host.submitTransaction).toHaveBeenCalledWith({
      spend_bundle: {
        coin_spends: COIN_SPENDS,
        aggregated_signature: 'signed',
      },
    });
    expect(host.signCoinSpends).toHaveBeenCalledOnce();
  });

  it('gives a cold wallet the raw data up front, and nothing to submit', () => {
    host.wallet = { ...host.wallet, isReadOnly: true, allowUnsigned: true };
    confirm();

    expect(screen.getByText(/Cold wallets cannot sign/)).toBeTruthy();
    expect(screen.getAllByRole('button', { name: 'Copy JSON' })).toHaveLength(
      1,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Copy JSON' }));
    expect(host.writeText).toHaveBeenCalledWith(
      expect.stringContaining('"parent_coin_info": "0xparent"'),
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
    expect(screen.queryByText('You Send')).toBeNull();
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

  it('only warns about payments that are not guaranteed', () => {
    const notGuaranteed = /^This payment isn't guaranteed\./;
    const spent = {
      fee: 5e11,
      declared_fee: 0,
      inputs: [spend('own', xch, [output(ALICE, 5e11, true)], 1e12)],
    };
    show(<TransactionReview summary={summary(spent)} source='external' />);
    expect(screen.getAllByText('You')).toHaveLength(1);
    expect(screen.getByText('Undeclared Fee')).toBeTruthy();
    expect(screen.queryByText(notGuaranteed)).toBeNull();
    cleanup();

    // Getting as much as the fee doesn't make up for it.
    const unguaranteed_payments = [
      spend('gift', xch, [output(BOB, 5e11, true)], 5e11),
    ];
    show(
      <TransactionReview
        summary={summary({ ...spent, unguaranteed_payments })}
        source='external'
      />,
    );
    expect(screen.getAllByText('You')).toHaveLength(2);
    expect(screen.getByText('Undeclared Fee')).toBeTruthy();
    expect(screen.getAllByText(notGuaranteed)).toHaveLength(1);
  });

  it.each([
    ['external', 1],
    ['wallet', 0],
  ] as const)(
    'warns when an %s transaction changes a vault',
    (source, count) => {
      show(
        <TransactionReview
          summary={summary({ inputs: [spend('vault', null, [])] })}
          source={source}
        />,
      );
      expect(screen.queryAllByText('This changes the vault')).toHaveLength(
        count,
      );
    },
  );

  it("warns that a coin it can't identify could be worth more", () => {
    const title = "Sage can't identify some of this";
    const inputs = [
      spend('known', xch, [output(BOB, 1e12)], 1e12),
      spend('unknown', xch, [], 1),
    ];
    show(<TransactionReview summary={summary({ inputs })} source='external' />);
    expect(screen.queryByText(title)).toBeNull();
    expect(screen.queryByText('Unidentified')).toBeNull();
    cleanup();

    const unidentified = [{ coin_id: 'unknown', amount: 1 }];
    show(
      <TransactionReview
        summary={summary({ inputs, unidentified })}
        source='external'
      />,
    );
    const [alert] = screen.getAllByRole('alert');
    expect(within(alert).getByText(title)).toBeTruthy();
    expect(
      within(alert).getByText(/could be worth more than the TXCH shown/),
    ).toBeTruthy();
    expect(within(alert).getByText('0.000000000001 TXCH')).toBeTruthy();
    expect(within(alert).getByText('unknown')).toBeTruthy();
    expect(within(alert).queryByText('known')).toBeNull();
    expect(within(alert).queryByText(/coins:/)).toBeNull();
    // It isn't called XCH in the list of coins either.
    expect(screen.getAllByText('Unidentified')).toHaveLength(1);
    cleanup();

    // An NFT is still one, and so is the XCH that it holds.
    const nft = { asset_id: 'nft1abc', kind: 'nft', name: 'Art' };
    show(
      <TransactionReview
        summary={summary({
          inputs: [spend('nft', nft, [], 2001)],
          unidentified: [{ coin_id: 'nft', amount: 2001 }],
        })}
        source='external'
      />,
    );
    expect(screen.getByText(title)).toBeTruthy();
    expect(screen.getByText('Chia')).toBeTruthy();
    expect(screen.queryByText('Unidentified')).toBeNull();
    cleanup();

    // Some of them have to be scrolled to.
    const many = [1, 2, 3, 4].map((amount) => ({
      coin_id: `unknown ${amount}`,
      amount,
    }));
    show(
      <TransactionReview
        summary={summary({ inputs, unidentified: many })}
        source='external'
      />,
    );
    expect(screen.getByText('4 coins:')).toBeTruthy();
  });

  it('warns about a revocable token even if it only appears as unaccounted', () => {
    show(
      <TransactionReview
        summary={summary({
          inputs: [],
          unaccounted: [
            { asset: { ...cat, revocation_address: BOB }, amount: 1000 },
          ],
        })}
        source='external'
      />,
    );

    const item = screen.getByRole('listitem');
    expect(within(item).getByText(CAT_ID)).toBeTruthy();
    expect(
      within(item).getByText('This token can be taken back at any time.'),
    ).toBeTruthy();
  });

  it('keeps the last mojo of large amounts in approval warnings', () => {
    const language = vi
      .spyOn(navigator, 'language', 'get')
      .mockReturnValue('en-US');
    try {
      const amount = '100000000000000001';
      show(
        <TransactionReview
          summary={summary({
            inputs: [],
            unaccounted: [
              { asset: xch, amount },
              { asset: { ...cat, ticker: 'TKN' }, amount },
            ],
          })}
          source='external'
        />,
      );
      expect(screen.getByText('100,000.000000000001 TXCH')).toBeTruthy();
      expect(screen.getByText('100,000,000,000,000.001 TKN')).toBeTruthy();
    } finally {
      language.mockRestore();
    }
  });

  it("warns about what isn't certain to go anywhere", () => {
    const unaccounted = [
      { asset: xch, amount: 5e11 },
      { asset: { ...cat, ticker: 'TXCH' }, amount: 600 },
      {
        asset: { ...cat, asset_id: 'nft1', name: 'Art', kind: 'nft' },
        amount: 1,
      },
    ] as TransactionSummary['unaccounted'];
    show(
      <TransactionReview
        summary={summary({ unaccounted })}
        source='external'
      />,
    );
    const [alert] = screen.getAllByRole('alert');
    expect(
      Array.from(alert.querySelectorAll('li')).map((item) =>
        Array.from(item.children).map((line) => line.textContent),
      ),
    ).toEqual([
      ['0.5 TXCH'],
      // Its ID tells it apart from the real thing.
      ['0.6 TXCH', cat.asset_id],
      ['NFT Art', 'nft1'],
    ]);
  });

  it('says who can still take something back, wherever it is listed', () => {
    const clawback = { sender_address: BOB, receiver_address: ALICE };
    show(
      <TransactionReview
        summary={summary({
          inputs: [
            spend(
              'token',
              { ...cat, revocation_address: BOB },
              [{ ...output(ALICE, 1000), clawback }],
              1000,
            ),
          ],
        })}
        source='external'
      />,
    );
    // What's sent, and its coin.
    expect(
      screen.getAllByText(
        `Until it's claimed, this can be taken back by ${BOB}`,
      ),
    ).toHaveLength(2);
    // The coin that's spent, too.
    expect(
      screen.getAllByText('This token can be taken back at any time.'),
    ).toHaveLength(3);
  });

  it.each([
    [false, 'Verified'],
    [true, 'Verified recently'],
  ])('shows every handle with the address it resolves to', (cached, status) => {
    show(
      <TransactionReview
        summary={summary({
          handles: [
            {
              handle: 'alex',
              address: ALICE,
              cached,
              updated_height: 9,
            },
          ],
        })}
        source='wallet'
        showSent={false}
      />,
    );
    expect(screen.getByText('@alex')).toBeTruthy();
    expect(screen.getByText(status)).toBeTruthy();
    expect(screen.getByText(ALICE)).toBeTruthy();
    expect(screen.getByText('Last updated at height 9')).toBeTruthy();
  });

  it.each([
    ['wallet', 1],
    ['external', 0],
  ] as const)(
    'words an %s transaction with nothing to list as sent',
    (source, count) => {
      show(
        <TransactionReview
          summary={summary({
            inputs: [spend('coin', xch, [output(ALICE, 5e12, true)])],
          })}
          source={source}
        />,
      );
      expect(screen.queryAllByText(/No assets being sent/)).toHaveLength(count);
      expect(screen.queryByText('Sending')).toBeNull();
      expect(screen.getByText('Network Fee')).toBeTruthy();
    },
  );

  it("lists the coins of someone else's transaction, and doesn't say this wallet pays", () => {
    show(<TransactionReview summary={summary()} source='external' />);
    expect(screen.getByText('input-coin')).toBeTruthy();
    expect(screen.getByText('Sending')).toBeTruthy();
    expect(screen.queryByText('Spending')).toBeNull();
    expect(host.getToken).not.toHaveBeenCalled();
  });
});

it.each(['en-US', 'de-DE', 'es-MX', 'zh-CN'])(
  'keeps the amount and recipient count separate in the %s review',
  async (locale) => {
    await loadCatalog(locale);
    show(
      <TransactionReview
        summary={summary({
          inputs: [
            spend(
              'coin',
              xch,
              [output(ALICE, 2e12), output(BOB, 5e11)],
              2.5e12,
            ),
          ],
        })}
        source='wallet'
      />,
    );
    expect(screen.getByText('2.5 TXCH')).toBeTruthy();
    expect(screen.getByText(/^[^0-9]*2[^0-9]*$/)).toBeTruthy();
    expect(screen.getAllByRole('listitem')).toHaveLength(2);
    expect(screen.getByText(ALICE)).toBeTruthy();
    expect(screen.getByText(BOB)).toBeTruthy();
  },
);
