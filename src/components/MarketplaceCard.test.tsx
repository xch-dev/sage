// @vitest-environment jsdom

import { OfferSummary } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { MarketplaceCard } from './MarketplaceCard';
import { OfferCard } from './OfferCard';

const { writeText } = vi.hoisted(() => ({
  writeText: vi.fn(async () => undefined),
}));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('@/bindings', () => ({
  commands: { getCats: async () => ({ cats: [] }) },
}));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { ticker: 'TXCH', precision: 12 } } }),
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/hooks/useNetwork', () => ({
  useNetwork: () => ({ isTestnet: true }),
}));
vi.mock('@/lib/offerUpload', () => ({ getOfferHash: async () => 'hash' }));
vi.mock('@/lib/marketplaces', () => ({ marketplaces: [] }));
vi.mock('@/components/StyledQrCode', () => ({ default: () => null }));
vi.mock('@/components/Assets', () => ({ Assets: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

const summary = {
  fee: 0,
  maker: [],
  taker: [],
} as unknown as OfferSummary;

it("copies the offer's link on a marketplace that lists it", async () => {
  render(
    <I18nProvider i18n={i18n}>
      <MarketplaceCard
        offer='offer1abc'
        offerId='id'
        offerSummary={summary}
        isTestnet
        marketplace={{
          id: 'market',
          name: 'Market',
          logo: '',
          qrCodeLogo: null,
          isSupported: () => true,
          isOnMarketplace: async () => true,
          uploadToMarketplace: vi.fn(),
          getMarketplaceLink: (hash, isTestnet) =>
            `https://market.test/${hash}/${isTestnet}`,
        }}
      />
    </I18nProvider>,
  );
  fireEvent.click(
    await screen.findByRole('button', { name: 'Copy marketplace link' }),
  );
  expect(await screen.findByRole('button', { name: 'Copied' })).toBeTruthy();
  expect(writeText).toHaveBeenCalledWith('https://market.test/hash/true');
});

it('copies an offer', async () => {
  render(
    <I18nProvider i18n={i18n}>
      <OfferCard offer='offer1abc' summary={summary} />
    </I18nProvider>,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Copy offer' }));
  expect(await screen.findByRole('button', { name: 'Copied' })).toBeTruthy();
  expect(writeText).toHaveBeenCalledWith('offer1abc');
});
