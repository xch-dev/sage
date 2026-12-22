// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { ImportSpendBundleDialog } from './ImportSpendBundleDialog';

const { viewCoinSpends } = vi.hoisted(() => ({ viewCoinSpends: vi.fn() }));

vi.mock('@/bindings', () => ({ commands: { viewCoinSpends } }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { ticker: 'TXCH', precision: 12 } } }),
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/hooks/useBiometric', () => ({ useBiometric: () => ({}) }));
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
    },
  });
  render(
    <I18nProvider i18n={i18n}>
      <ImportSpendBundleDialog open setOpen={vi.fn()} />
    </I18nProvider>,
  );
  fireEvent.change(screen.getByLabelText('Spend bundle JSON'), {
    target: {
      value: JSON.stringify({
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
      }),
    },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Review' }));

  expect(await screen.findByText(/also spends 1 coin/)).toBeTruthy();
  expect(screen.getByText('known-coin')).toBeTruthy();
  expect(screen.getByText('Sending')).toBeTruthy();
  expect(screen.queryByText('You send')).toBeNull();
  expect(screen.queryByText('From')).toBeNull();
});
