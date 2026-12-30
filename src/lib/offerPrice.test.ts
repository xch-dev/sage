import { Asset, OfferAsset, PartialOfferSummary } from '@/bindings';
import { OfferState } from '@/state';
import { describe, expect, it } from 'vitest';
import {
  applyOfferPrice,
  invertedPrice,
  priceFromAmounts,
  quoteFor,
  requestedAmountAtPrice,
  stateSwapTokens,
  summarySwap,
} from './offerPrice';

const USDC = 'a'.repeat(64);

function asset(overrides: Partial<Asset>): Asset {
  return {
    asset_id: USDC,
    name: null,
    ticker: 'USDC',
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

function side(assetValue: Asset, amount: number): OfferAsset {
  return {
    asset: assetValue,
    amount,
    royalty: 0,
    nft_royalty: null,
    option_assets: null,
    nft_metadata_updater_kind: null,
  };
}

const xch = asset({ asset_id: null, ticker: 'XCH', precision: 12 });
const usdc = asset({});

function state(
  offered: string,
  requested: string,
  price: OfferState['price'],
): OfferState {
  return {
    offered: {
      tokens: [{ asset_id: USDC, amount: offered }],
      nfts: [],
      options: [],
    },
    requested: {
      tokens: [{ asset_id: null, amount: requested }],
      nfts: [],
      options: [],
    },
    fee: '',
    expiration: null,
    splitNftOffers: false,
    preSplit: false,
    preSplitFee: '',
    price,
  };
}

describe('summarySwap', () => {
  it('prices a token for token offer', () => {
    const swap = summarySwap({
      maker: [side(usdc, 28_000)],
      taker: [side(xch, 33_600_000_000_000)],
    });
    if (!swap) throw new Error('expected a swap');
    const quote = quoteFor(swap, true);
    expect(quote.value.toFixed()).toBe('1.2');
    expect([quote.quote, quote.base]).toEqual(['XCH', 'USDC']);
  });

  it('ignores offers with an NFT or more than one asset a side', () => {
    const nft = side(asset({ kind: 'nft', asset_id: 'nft1x' }), 1);
    expect(summarySwap({ maker: [nft], taker: [side(xch, 1)] })).toBeNull();
    expect(
      summarySwap({
        maker: [side(usdc, 1), side(xch, 1)],
        taker: [side(xch, 1)],
      }),
    ).toBeNull();
    expect(summarySwap({ maker: [side(usdc, 1)], taker: [] })).toBeNull();
  });

  it('has no price for a partial offer whose terms are unverified', () => {
    const summary = {
      maker: [side(usdc, 28_000)],
      taker: [side(xch, 33_600_000_000_000)],
    };
    const partial = (is_verified: boolean) =>
      ({ is_verified }) as unknown as PartialOfferSummary;
    expect(summarySwap({ ...summary, partial: partial(false) })).toBeNull();
    expect(summarySwap({ ...summary, partial: partial(true) })).not.toBeNull();
  });
});

describe('summarySwap units', () => {
  it('names a token without a ticker or name by its shortened asset ID', () => {
    const nameless = asset({ ticker: null, name: null });
    const xch = asset({ asset_id: null, ticker: 'XCH', precision: 12 });
    const swap = summarySwap({
      maker: [side(nameless, 28_000)],
      taker: [side(xch, 33_600_000_000_000)],
    });
    expect(swap?.offered.unit).toBe('aaaa...aaaa');
    expect(swap?.requested.unit).toBe('XCH');
  });

  it('treats an empty ticker as none', () => {
    const maker = [side(asset({ ticker: '', name: 'Dollar' }), 28_000)];
    const taker = [side(asset({ ticker: '', name: '' }), 1_000)];
    const swap = summarySwap({ maker, taker });
    expect(swap?.offered.unit).toBe('Dollar');
    expect(swap?.requested.unit).toBe('aaaa...aaaa');
  });
});

describe('requestedAmountAtPrice', () => {
  it('multiplies by a price in requested units', () => {
    expect(requestedAmountAtPrice('28', '1.2', true, 12)).toBe('33.6');
  });

  it('divides by a price in offered units', () => {
    expect(requestedAmountAtPrice('10', '2', false, 3)).toBe('5');
  });

  it('rounds up to the requested precision', () => {
    expect(requestedAmountAtPrice('10', '3', false, 3)).toBe('3.334');
  });

  it('is empty without an amount or price', () => {
    expect(requestedAmountAtPrice('', '1.2', true, 12)).toBe('');
    expect(requestedAmountAtPrice('28', '0', true, 12)).toBe('');
  });
});

describe('priceFromAmounts and invertedPrice', () => {
  it('works out the price either way round', () => {
    expect(priceFromAmounts('28', '33.6', true)).toBe('1.2');
    expect(priceFromAmounts('28', '33.6', false)).toBe('0.833333333333');
    expect(invertedPrice('1.2')).toBe('0.833333333333');
    expect(invertedPrice('')).toBe('');
  });
});

describe('applyOfferPrice', () => {
  it('sets the requested amount from the price', () => {
    const next = applyOfferPrice(
      state('28', '', { value: '1.2', quoteIsRequested: true }),
    );
    expect(next.requested.tokens[0].amount).toBe('33.6');
  });

  it('keeps amounts that already give the price', () => {
    const current = state('28', '33.6', {
      value: '0.833333333333',
      quoteIsRequested: false,
    });
    expect(applyOfferPrice(current)).toBe(current);
  });

  it('stops pricing once the requested token is removed', () => {
    const current = state('28', '33.6', {
      value: '1.2',
      quoteIsRequested: true,
    });
    const next = applyOfferPrice({
      ...current,
      requested: { ...current.requested, tokens: [] },
    });
    expect(next.price).toBeNull();
  });

  it('keeps pricing while the offer briefly has a second token', () => {
    const current = state('28', '33.6', {
      value: '1.2',
      quoteIsRequested: true,
    });
    const next = applyOfferPrice({
      ...current,
      requested: {
        ...current.requested,
        tokens: [...current.requested.tokens, { asset_id: USDC, amount: '' }],
      },
    });
    expect(next.price).toEqual(current.price);
  });

  it('keeps the entered amounts while there is no price', () => {
    const current = state('', '33.6', { value: '', quoteIsRequested: true });
    expect(applyOfferPrice(current)).toBe(current);
    const cleared = state('28', '33.6', { value: '0', quoteIsRequested: true });
    expect(applyOfferPrice(cleared)).toBe(cleared);
  });

  it('follows the price once an amount to price is entered', () => {
    const next = applyOfferPrice(
      state('28', '5', { value: '1.2', quoteIsRequested: true }),
    );
    expect(next.requested.tokens[0].amount).toBe('33.6');
  });

  it('leaves offers that are not made by price alone', () => {
    const current = state('28', '5', null);
    expect(applyOfferPrice(current)).toBe(current);
  });
});

describe('stateSwapTokens', () => {
  it('ignores NFT and option rows that have not been filled in', () => {
    const current = state('28', '33.6', null);
    expect(
      stateSwapTokens({
        ...current,
        requested: { ...current.requested, nfts: [''], options: [''] },
      }),
    ).not.toBeNull();
  });

  it('is not a swap when both sides are the same token', () => {
    const current = state('28', '33.6', null);
    expect(
      stateSwapTokens({
        ...current,
        requested: {
          ...current.requested,
          tokens: [{ asset_id: USDC, amount: '1' }],
        },
      }),
    ).toBeNull();
  });
});
