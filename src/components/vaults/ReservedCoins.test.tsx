// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { ReservedCoins } from './ReservedCoins';

const host = vi.hoisted(() => ({
  isVault: true,
  coins: [] as unknown[],
  offers: [] as unknown[],
  getReservedCoins: vi.fn(),
}));

vi.mock('@/bindings', () => ({
  commands: { getReservedCoins: host.getReservedCoins },
  events: { syncEvent: { listen: async () => () => undefined } },
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ isVault: host.isVault, isTransactionDisabled: false }),
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: vi.fn() }),
}));
vi.mock('@/lib/offers', () => ({
  fetchOfferRecords: async (ids: string[]) =>
    host.offers.filter((o) =>
      ids.includes((o as { offer_id: string }).offer_id),
    ),
}));
vi.mock('@/lib/partialOffers', () => ({
  canCancelOffer: (offer: { status: string }) => offer.status === 'active',
}));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { ticker: 'XCH', precision: 12 } } }),
}));
vi.mock('@/components/AssetIcon', () => ({ AssetIcon: () => null }));
vi.mock('@/components/ConfirmationDialog', () => ({ default: () => null }));
vi.mock('@/components/dialogs/CancelOfferDialog', () => ({
  CancelOfferDialog: () => null,
}));

beforeAll(() => i18n.loadAndActivate({ locale: 'en', messages: {} }));
beforeEach(() => {
  host.isVault = true;
  host.offers = [];
  host.getReservedCoins.mockImplementation(async () => ({ coins: host.coins }));
});
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

function coin(coin_id: string, offer_id: string | null, xch: number) {
  return {
    coin_id,
    offer_id,
    amount: String(xch * 1e12),
    asset: { asset_id: null, kind: 'token' },
  };
}

function show() {
  render(
    <I18nProvider i18n={i18n}>
      <ReservedCoins />
    </I18nProvider>,
  );
}

it("lists what can't be got back through an offer", async () => {
  host.coins = [
    coin('a', 'open', 1),
    coin('b', 'over', 2),
    coin('c', 'over', 3),
    coin('d', null, 4),
    coin('e', 'deleted', 5),
  ];
  host.offers = [
    { offer_id: 'open', status: 'active' },
    { offer_id: 'over', status: 'expired' },
  ];
  show();

  expect(await screen.findByText('2 XCH')).toBeTruthy();
  expect(screen.getByText('3 XCH')).toBeTruthy();
  expect(screen.getByText('4 XCH')).toBeTruthy();
  // It's cancelled like any other offer.
  expect(screen.queryByText('1 XCH')).toBeNull();
  // Coins of the same offer are taken back together.
  expect(screen.getAllByRole('button', { name: 'Take Back' })).toHaveLength(3);
  expect(screen.getAllByText('The offer is over.')).toHaveLength(1);
  expect(screen.getAllByText(/doesn't have the offer/)).toHaveLength(2);
});

it('shows nothing if there are none', async () => {
  host.coins = [];
  show();
  await waitFor(() => expect(host.getReservedCoins).toHaveBeenCalled());
  expect(screen.queryByText('Set Aside for Other Offers')).toBeNull();
});

it("doesn't look for any in other wallets", () => {
  host.isVault = false;
  show();
  expect(host.getReservedCoins).not.toHaveBeenCalled();
});
