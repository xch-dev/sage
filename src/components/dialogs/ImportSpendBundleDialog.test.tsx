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
import { afterEach, expect, it, vi } from 'vitest';
import { ImportSpendBundleDialog } from './ImportSpendBundleDialog';

const { viewCoinSpends, signCoinSpends, writeText, addError } = vi.hoisted(
  () => ({
    viewCoinSpends: vi.fn(),
    signCoinSpends: vi.fn(),
    writeText: vi.fn(),
    addError: vi.fn(),
  }),
);

vi.mock('@/bindings', () => ({ commands: { viewCoinSpends, signCoinSpends } }));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { ticker: 'TXCH', precision: 12 } } }),
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: async () => true }),
}));
vi.mock('@/hooks/usePrices', () => ({
  usePrices: () => ({ fiatCurrency: null }),
}));
vi.mock('@/hooks/useFeeRates', () => ({
  useFeeRates: () => ({ minimum_fee_per_cost: 1, tiers: [] }),
}));
vi.mock('@/components/AddressLabels', () => ({ AddressLabels: () => null }));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ wallet: { name: 'Spending', fingerprint: 1 } }),
}));

i18n.loadAndActivate({ locale: 'en-US', messages: {} });
afterEach(cleanup);

const hex = (byte: string, length = 32) => `0x${byte.repeat(length)}`;

const BUNDLE = {
  coin_spends: [
    {
      coin: {
        parent_coin_info: hex('11'),
        puzzle_hash: hex('22'),
        amount: 1,
      },
      puzzle_reveal: '0x01',
      solution: '0x80',
    },
  ],
  aggregated_signature: hex('33', 96),
};

it("reviews a bundle as someone else's transaction", async () => {
  viewCoinSpends.mockResolvedValue({
    summary: {
      fee: 0,
      declared_fee: 0,
      cost: 1,
      handles: [],
      inputs: [
        {
          coin_id: 'known-coin',
          amount: 1e12,
          address: 'txch1them',
          asset: { asset_id: null, kind: 'token', ticker: 'TXCH' },
          outputs: [
            {
              coin_id: 'paid',
              amount: 1e12,
              address: 'txch1payee',
              receiving: false,
              burning: false,
            },
          ],
        },
        {
          coin_id: 'unknown-coin',
          amount: 1,
          address: 'txch1them',
          asset: null,
          outputs: [],
        },
      ],
      unaccounted: [{ asset: null, amount: 1 }],
    },
  });
  render(
    <I18nProvider i18n={i18n}>
      <ImportSpendBundleDialog open setOpen={vi.fn()} />
    </I18nProvider>,
  );
  fireEvent.change(screen.getByLabelText('Spend bundle JSON'), {
    target: {
      value: JSON.stringify(BUNDLE),
    },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Review' }));

  expect(
    await screen.findByText(/Some of this isn.t accounted for/),
  ).toBeTruthy();
  expect(screen.getByText('known-coin')).toBeTruthy();
  expect(screen.getByText('Sending')).toBeTruthy();
  expect(screen.queryByText('You Send')).toBeNull();
  expect(screen.queryByText('From')).toBeNull();
});

it('copies the bundle as it is now, and only says so for that one', async () => {
  viewCoinSpends.mockResolvedValue({
    summary: { fee: 0, declared_fee: 0, cost: 1, handles: [], inputs: [] },
  });
  writeText.mockRejectedValueOnce(new Error('No clipboard'));
  const signature = hex('44', 96);
  signCoinSpends.mockResolvedValue({
    spend_bundle: { ...BUNDLE, aggregated_signature: signature },
  });
  render(
    <I18nProvider i18n={i18n}>
      <ImportSpendBundleDialog open setOpen={vi.fn()} />
    </I18nProvider>,
  );
  fireEvent.change(screen.getByLabelText('Spend bundle JSON'), {
    target: { value: JSON.stringify(BUNDLE) },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Review' }));
  const copy = await screen.findByRole('button', { name: 'Copy' });
  expect(screen.queryByText(/No assets being sent/)).toBeNull();

  fireEvent.click(copy);
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(copy.textContent).toBe('Copy');

  fireEvent.click(copy);
  await waitFor(() => expect(copy.textContent).toBe('Copied'));
  expect(JSON.parse(writeText.mock.lastCall?.[0])).toEqual(BUNDLE);

  fireEvent.click(screen.getByRole('button', { name: /Sign/ }));
  await waitFor(() => expect(copy.textContent).toBe('Copy'));
  fireEvent.click(copy);
  await waitFor(() => expect(copy.textContent).toBe('Copied'));
  expect(JSON.parse(writeText.mock.lastCall?.[0]).aggregated_signature).toBe(
    signature,
  );
});
