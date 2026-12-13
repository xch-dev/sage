// @vitest-environment jsdom

import { OfferRecord } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { OfferSummaryCard } from './OfferSummaryCard';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

function record(isVerified: boolean): OfferRecord {
  const asset = (ticker: string, assetId: string) => ({
    asset_id: assetId,
    name: null,
    ticker,
    precision: 3,
    icon_url: null,
    description: null,
    is_sensitive_content: false,
    is_visible: true,
    revocation_address: null,
    kind: 'token' as const,
  });

  const offerAsset = (ticker: string, assetId: string, amount: number) => ({
    asset: asset(ticker, assetId),
    amount,
    royalty: 0,
    nft_royalty: null,
    option_assets: null,
    nft_metadata_updater_kind: null,
  });

  return {
    offer_id: 'b'.repeat(64),
    offer: '',
    kind: 'partial',
    status: 'active',
    creation_timestamp: 1_700_000_000,
    summary: {
      fee: 0,
      maker: [offerAsset('SBX', 'a'.repeat(64), 3000)],
      taker: [offerAsset('USDC', 'd'.repeat(64), isVerified ? 7000 : 0)],
      expiration_height: null,
      expiration_timestamp: null,
      partial: {
        coin_id: 'c'.repeat(64),
        is_verified: isVerified,
        total_offered_amount: 3000,
        remaining_offered_amount: 3000,
        filled_offered_amount: 0,
        filled_requested_amount: 0,
        remaining_requested_amount: isVerified ? 7000 : null,
        min_requested_amount: isVerified ? 1 : null,
        required_fee: isVerified ? 0 : null,
        price_numerator: isVerified ? 3 : null,
        price_denominator: isVerified ? 7 : null,
        fills: [],
      },
    },
  };
}

function renderCard(offer: OfferRecord) {
  return render(
    <I18nProvider i18n={i18n}>
      <OfferSummaryCard record={offer} content={null} />
    </I18nProvider>,
  );
}

describe('OfferSummaryCard', () => {
  it("doesn't state amounts that aren't known for a partial offer found on chain", () => {
    const { container } = renderCard(record(false));

    expect(container.textContent).toContain('USDC · Unknown amount');
    expect(container.textContent).not.toContain('0 USDC');
    expect(screen.getByText('Progress unknown')).toBeTruthy();
    expect(screen.queryByRole('progressbar')).toBeNull();
  });

  it('states the amounts and progress of a partial offer with known terms', () => {
    const { container } = renderCard(record(true));

    expect(container.textContent).toContain('7 USDC');
    expect(container.textContent).not.toContain('Unknown amount');
    expect(screen.getByRole('progressbar')).toBeTruthy();
  });
});
