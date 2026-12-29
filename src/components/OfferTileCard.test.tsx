// @vitest-environment jsdom

import { Asset, OfferAsset, OfferRecord } from '@/bindings';
import { loadCatalog } from '@/i18n';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { OfferTileCard, offerSummaryLabel } from './OfferTileCard';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

const NOW = Date.UTC(2026, 0, 10, 12, 0, 0);
const NOW_SECONDS = Math.floor(NOW / 1000);

function asset(overrides: Partial<Asset>): Asset {
  return {
    asset_id: 'a'.repeat(64),
    name: null,
    ticker: null,
    precision: 3,
    icon_url: null,
    description: null,
    is_sensitive_content: false,
    is_visible: true,
    revocation_address: null,
    kind: 'token',
    ...overrides,
  };
}

function offered(assetValue: Asset, amount: number): OfferAsset {
  return {
    asset: assetValue,
    amount,
    royalty: 0,
    nft_royalty: null,
    option_assets: null,
    nft_metadata_updater_kind: null,
  };
}

const sbx = offered(asset({ name: 'Spacebucks', ticker: 'SBX' }), 1_500_000);
const nft = offered(
  asset({
    asset_id: 'nft1x',
    name: 'Chia Friends #42',
    kind: 'nft',
    precision: 0,
  }),
  1,
);

function record(overrides: Partial<OfferRecord['summary']> = {}): OfferRecord {
  return {
    offer_id: 'b'.repeat(64),
    offer: 'offer1…',
    status: 'active',
    creation_timestamp: NOW_SECONDS - 2 * 3600,
    summary: {
      fee: 0,
      maker: [sbx],
      taker: [nft],
      expiration_height: null,
      expiration_timestamp: NOW_SECONDS + 3 * 86400,
      ...overrides,
    },
  };
}

describe('OfferTileCard', () => {
  it('shows compact token amounts and NFT names without an amount', () => {
    render(<OfferTileCard record={record()} content={null} now={NOW} />);

    expect(screen.getByText('1.5K')).toBeTruthy();
    expect(screen.getByText('SBX')).toBeTruthy();
    expect(screen.getByText('Chia Friends #42')).toBeTruthy();
    expect(screen.queryByText('1')).toBeNull();
  });

  it('shows the status as text next to its icon', () => {
    render(<OfferTileCard record={record()} content={null} now={NOW} />);
    expect(screen.getByText('Active')).toBeTruthy();
  });

  it('collapses extra assets on a side into +N', () => {
    const extra = offered(
      asset({ asset_id: 'c'.repeat(64), ticker: 'MRMT' }),
      5,
    );
    const third = offered(
      asset({ asset_id: 'd'.repeat(64), ticker: 'PURE' }),
      7,
    );
    render(
      <OfferTileCard
        record={record({ maker: [sbx, extra, third] })}
        content={null}
        now={NOW}
      />,
    );
    expect(screen.getByText('+2')).toBeTruthy();
  });

  it('shows only the expiry for live offers', () => {
    render(<OfferTileCard record={record()} content={null} now={NOW} />);
    expect(screen.getByText('in 3d')).toBeTruthy();
    expect(screen.queryByText('2h ago')).toBeNull();
  });

  it('shows only the age for ended offers', () => {
    render(
      <OfferTileCard
        record={{ ...record(), status: 'expired' }}
        content={null}
        now={NOW}
      />,
    );
    expect(screen.getByText('2h ago')).toBeTruthy();
    expect(screen.queryByText('in 3d')).toBeNull();
  });

  it('shows dust amounts as a floor with the exact value in the title', () => {
    const dust = offered(
      asset({ asset_id: 'e'.repeat(64), ticker: 'XCH', precision: 12 }),
      1,
    );
    render(
      <OfferTileCard
        record={record({ maker: [dust] })}
        content={null}
        now={NOW}
      />,
    );
    expect(screen.getByText('<0.001').title).toBe('0.000000000001');
  });

  it('shows the block height for height-based expiry', () => {
    render(
      <OfferTileCard
        record={record({
          expiration_timestamp: null,
          expiration_height: 123456,
        })}
        content={null}
        now={NOW}
      />,
    );
    expect(screen.getByTitle('Expires at block 123456')).toBeTruthy();
  });

  it('shows no expiry for offers that never expire', () => {
    render(
      <OfferTileCard
        record={record({ expiration_timestamp: null })}
        content={null}
        now={NOW}
      />,
    );
    expect(screen.queryByText('in 3d')).toBeNull();
    expect(screen.queryByTitle(/Expires at block/)).toBeNull();
    expect(screen.getByText('2h ago')).toBeTruthy();
  });

  it('renders the selection checkbox only in multi-select', () => {
    const { rerender } = render(
      <OfferTileCard record={record()} content={null} now={NOW} />,
    );
    expect(screen.queryByRole('checkbox')).toBeNull();

    rerender(
      <OfferTileCard
        record={record()}
        content={null}
        now={NOW}
        selectionState={[true, () => undefined]}
      />,
    );
    expect(screen.getByRole('checkbox')).toBeTruthy();
  });
});

describe('offerSummaryLabel', () => {
  it('describes the trade for screen readers', () => {
    expect(offerSummaryLabel(record(), NOW)).toBe(
      'Active offer: 1,500 SBX for Chia Friends #42, expires in 3d',
    );
  });

  it('omits expiry when the offer never expires', () => {
    expect(offerSummaryLabel(record({ expiration_timestamp: null }), NOW)).toBe(
      'Active offer: 1,500 SBX for Chia Friends #42',
    );
  });

  it("doesn't state amounts that aren't known for a partial offer found on chain", () => {
    const unverified = record({
      expiration_timestamp: null,
      taker: [offered(asset({ ticker: 'USDC' }), 0)],
      partial: {
        coin_id: 'c'.repeat(64),
        is_verified: false,
        total_offered_amount: 1_500_000,
        remaining_offered_amount: 1_500_000,
        filled_offered_amount: 0,
        filled_requested_amount: 0,
        remaining_requested_amount: null,
        min_requested_amount: null,
        required_fee: null,
        price_numerator: null,
        price_denominator: null,
        fills: [],
      },
    });

    expect(offerSummaryLabel(unverified, NOW)).toBe(
      'Active partial offer with unknown terms: 1,500 SBX for an unknown amount of USDC',
    );

    render(
      <I18nProvider i18n={i18n}>
        <OfferTileCard record={unverified} content={null} now={NOW} />
      </I18nProvider>,
    );

    expect(screen.getByText('Unknown amount')).toBeTruthy();
    expect(screen.getByText('Progress unknown')).toBeTruthy();
    expect(screen.queryByRole('progressbar')).toBeNull();
    expect(screen.queryByText('0')).toBeNull();
  });

  it.each([
    ['de-DE', 'läuft', ' ab'],
    ['es-MX', 'vence', ''],
  ])('uses relative expiry wording in %s', async (locale, verb, suffix) => {
    const language = vi
      .spyOn(navigator, 'language', 'get')
      .mockReturnValue(locale);
    try {
      await loadCatalog(locale);
      const expiry = new Intl.RelativeTimeFormat(locale, {
        style: 'narrow',
      }).format(3, 'day');
      expect(offerSummaryLabel(record(), NOW)).toContain(
        `${verb} ${expiry}${suffix}`,
      );
    } finally {
      language.mockRestore();
      i18n.activate('en');
    }
  });
});
