// @vitest-environment jsdom

import type { OfferAsset, OfferSummary } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { TakeOfferConfirmation } from './confirmations/TakeOfferConfirmation';
import { OfferCard } from './OfferCard';

vi.mock('@/bindings', () => ({
  commands: { getCats: async () => ({ cats: [] }) },
}));
vi.mock('@/hooks/useNetwork', () => ({
  useNetwork: () => ({ isTestnet: true }),
}));
vi.mock('./AddressLabels', () => ({ AddressLabels: () => null }));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { precision: 12, ticker: 'XCH' } } }),
}));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});
afterEach(cleanup);

const nft: OfferAsset = {
  asset: {
    asset_id: 'nft1abcdef1111abcd',
    kind: 'nft',
    name: 'Collectible',
    ticker: null,
    precision: 0,
    icon_url: null,
    description: null,
    is_sensitive_content: false,
    is_visible: true,
    revocation_address: null,
  },
  amount: 1,
  royalty: 0,
  nft_royalty: { royalty_address: 'xch1creator', royalty_basis_points: 500 },
  option_assets: null,
  nft_metadata_updater_kind: 'any',
};

function payment(ticker: string, precision: number): OfferAsset {
  return {
    asset: {
      ...nft.asset,
      kind: 'token',
      asset_id: ticker === 'XCH' ? null : 'a'.repeat(64),
      name: null,
      ticker,
      precision,
    },
    nft_royalty: null,
    nft_metadata_updater_kind: null,
    option_assets: null,
    // The 5% royalty is rounded down to whole mojos by the wallet.
    amount: '200000000000000021',
    royalty: '10000000000000001',
  };
}

describe.each(['preview', 'confirmation'])('offer %s', (view) => {
  async function show(
    maker: OfferAsset[],
    taker: OfferAsset[],
    partial?: OfferSummary['partial'],
  ) {
    const summary: OfferSummary = {
      maker,
      taker,
      fee: 0,
      expiration_height: null,
      expiration_timestamp: null,
      partial,
    };
    await act(async () => {
      render(
        <I18nProvider i18n={i18n}>
          {view === 'preview' ? (
            <OfferCard summary={summary} />
          ) : (
            <TakeOfferConfirmation offer={summary} />
          )}
        </I18nProvider>,
      );
    });
  }

  it('shows no warning for a standard NFT and a token', async () => {
    await show(
      [{ ...nft, nft_metadata_updater_kind: 'default' }],
      [payment('XCH', 12)],
    );
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('warns once for the same mutable NFT on both sides even if renamed', async () => {
    await show([{ ...nft, asset: { ...nft.asset, name: 'Renamed' } }], [nft]);
    const warning = screen.getByRole('alert').textContent;
    expect(warning).toContain('This offer contains a mutable NFT');
    expect(warning?.match(/nft1abcdef\.\.\.abcd/g)).toHaveLength(1);
  });

  it('keeps distinct NFTs with the same shortened label and treats unknown updaters as mutable', async () => {
    await show(
      [
        {
          ...nft,
          asset: { ...nft.asset, asset_id: 'nft1abcdef2222abcd' },
          nft_metadata_updater_kind: 'unknown',
        },
      ],
      [nft],
    );
    expect(screen.getByRole('alert').textContent).toContain(
      'Collectible (nft1abcdef...abcd), Collectible (nft1abcdef...abcd)',
    );
  });

  const token = (ticker: string, precision: number, amount: string) => ({
    ...payment(ticker, precision),
    amount,
    royalty: 0,
  });
  const usdc = token('USDC', 3, '28000');
  const xch = token('XCH', 12, '33600000000000');

  it.each([
    ['bought with XCH', usdc, xch],
    ['sold for XCH', xch, usdc],
  ])(
    'prices a token %s in XCH, and either way round',
    async (_, maker, taker) => {
      await show([maker], [taker]);
      fireEvent.click(screen.getByRole('button', { name: '1.2 XCH per USDC' }));
      screen.getByRole('button', { name: '0.833333 USDC per XCH' });
    },
  );

  it('gives no price for an NFT or unverified terms', async () => {
    await show([nft], [xch]);
    expect(screen.queryByText('Price')).toBeNull();
    cleanup();
    await show([usdc], [xch], {
      is_verified: false,
      fills: [],
    } as unknown as OfferSummary['partial']);
    expect(screen.queryByText('Price')).toBeNull();
    expect(screen.queryByText(/XCH per USDC/)).toBeNull();
  });

  it.each([
    ['XCH', 12, '210,000.000000000022', '10,000.000000000001'],
    ['CAT', 3, '210,000,000,000,000.022', '10,000,000,000,000.001'],
  ] as const)(
    'includes the taker royalty once and preserves every mojo of %s',
    async (ticker, precision, total, royalty) => {
      await show([nft], [payment(ticker, precision)]);
      expect(document.body.textContent).toContain(`${total} ${ticker}`);
      expect(document.body.textContent).toContain(
        `Amount includes ${royalty} ${ticker} royalty`,
      );
    },
  );
});
