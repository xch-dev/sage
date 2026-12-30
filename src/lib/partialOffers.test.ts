import { OfferRecord, OfferSummary, PartialOfferSummary } from '@/bindings';
import BigNumber from 'bignumber.js';
import { describe, expect, it } from 'vitest';
import {
  canBePartialOffer,
  canCancelOffer,
  canDeleteOffer,
  hasUnknownTerms,
  partialFillFraction,
  partialOfferedAmount,
  remainingTrade,
} from './partialOffers';

function partial(
  overrides: Partial<PartialOfferSummary> = {},
): PartialOfferSummary {
  return {
    coin_id: 'coin',
    is_verified: true,
    total_offered_amount: 1000,
    remaining_offered_amount: 750,
    filled_offered_amount: 250,
    filled_requested_amount: 25,
    remaining_requested_amount: 75,
    min_requested_amount: 1,
    required_fee: 0,
    price_numerator: 10,
    price_denominator: 1,
    fills: [],
    ...overrides,
  };
}

function record(
  status: OfferRecord['status'],
  summary: PartialOfferSummary | null,
): OfferRecord {
  return {
    kind: summary ? 'partial' : 'normal',
    status,
    summary: { partial: summary },
  } as OfferRecord;
}

const assets = (...tokens: (string | null)[]) => ({
  tokens: tokens.map((asset_id) => ({ asset_id, amount: '1' })),
  nfts: [],
  options: [],
});

describe('partial offers', () => {
  it('trades what is left of a partial offer, and all of any other', () => {
    const summary = (partial: PartialOfferSummary | null) =>
      ({
        maker: [{ amount: 1000 }],
        taker: [{ amount: 100 }],
        partial,
      }) as OfferSummary;

    expect(remainingTrade(summary(null))).toEqual({
      maker: [{ amount: 1000 }],
      taker: [{ amount: 100 }],
    });
    expect(remainingTrade(summary(partial()))).toEqual({
      maker: [{ amount: 750 }],
      taker: [{ amount: 75 }],
    });
  });

  it('cancels normal offers only while they are active', () => {
    expect(canCancelOffer(record('active', null))).toBe(true);
    expect(canCancelOffer(record('expired', null))).toBe(false);
  });

  it('cancels partial offers that still hold funds and have known terms', () => {
    expect(canCancelOffer(record('active', partial()))).toBe(true);
    expect(canCancelOffer(record('expired', partial()))).toBe(true);
    expect(canCancelOffer(record('pending', partial()))).toBe(false);
    expect(canCancelOffer(record('completed', partial()))).toBe(false);
    expect(
      canCancelOffer(record('active', partial({ is_verified: false }))),
    ).toBe(false);
    expect(canCancelOffer(record('active', partial({ coin_id: null })))).toBe(
      false,
    );
  });

  it('keeps partial offers until they have ended', () => {
    expect(canDeleteOffer(record('expired', null))).toBe(true);
    expect(canDeleteOffer(record('expired', partial()))).toBe(false);
    expect(canDeleteOffer(record('active', partial()))).toBe(false);
    expect(canDeleteOffer(record('completed', partial()))).toBe(true);
    expect(canDeleteOffer(record('cancelled', partial()))).toBe(true);
    expect(
      canDeleteOffer(record('active', partial({ is_verified: false }))),
    ).toBe(true);
  });

  it('measures how much was filled', () => {
    expect(partialFillFraction(partial())).toBe(0.25);
    expect(partialFillFraction(partial({ total_offered_amount: 0 }))).toBe(0);
  });

  it('rounds the offered amount of a fill down', () => {
    const terms = partial({ price_numerator: 1, price_denominator: 3 });

    expect(partialOfferedAmount(terms, BigNumber(10))?.toString()).toBe('3');
    expect(
      partialOfferedAmount(partial({ price_numerator: null }), BigNumber(10)),
    ).toBeNull();
  });

  it('allows one token for a different one', () => {
    expect(canBePartialOffer(assets(null), assets('aa'))).toBe(true);
    expect(canBePartialOffer(assets('aa'), assets(null))).toBe(true);
    expect(canBePartialOffer(assets('aa'), assets('aa'))).toBe(false);
    expect(canBePartialOffer(assets(null, 'aa'), assets('bb'))).toBe(false);
    expect(canBePartialOffer(assets(null), assets())).toBe(false);
    expect(
      canBePartialOffer(assets(null), { ...assets('aa'), nfts: ['nft1'] }),
    ).toBe(false);
  });

  it("doesn't count NFT and option rows that haven't been filled in", () => {
    expect(
      canBePartialOffer(assets(null), {
        ...assets('aa'),
        nfts: [''],
        options: [''],
      }),
    ).toBe(true);
  });
});

describe('hasUnknownTerms', () => {
  it('is only true for a partial offer that is not verified', () => {
    expect(hasUnknownTerms(record('active', null).summary)).toBe(false);
    expect(hasUnknownTerms(record('active', partial()).summary)).toBe(false);
    expect(
      hasUnknownTerms(
        record('active', partial({ is_verified: false })).summary,
      ),
    ).toBe(true);
  });
});
