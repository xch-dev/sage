import { Asset, OfferAsset, PartialOfferSummary } from '@/bindings';
import { OfferState } from '@/state';
import { i18n } from '@lingui/core';
import BigNumber from 'bignumber.js';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import {
  applyOfferPrice,
  flippedPrice,
  formatQuote,
  priceFromAmounts,
  quoteFor,
  requestedAmountAtPrice,
  stateSwapTokens,
  summarySwap,
} from './offerPrice';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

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
  const price = (value: string, quoteIsRequested: boolean) => ({
    value,
    quoteIsRequested,
  });

  it('multiplies by a price in requested units', () => {
    expect(requestedAmountAtPrice('28', price('1.2', true), 12)).toBe('33.6');
  });

  it('divides by a price in offered units', () => {
    expect(requestedAmountAtPrice('10', price('2', false), 3)).toBe('5');
  });

  it('rounds up to the requested precision', () => {
    expect(requestedAmountAtPrice('10', price('3', false), 3)).toBe('3.334');
  });

  it('is empty without an amount or price', () => {
    expect(requestedAmountAtPrice('', price('1.2', true), 12)).toBe('');
    expect(requestedAmountAtPrice('28', price('0', true), 12)).toBe('');
  });

  it('uses the amounts a rounded price came from', () => {
    const thirds = {
      value: '0.333333333333',
      quoteIsRequested: false,
      amounts: { offered: '1', requested: '3' },
    };
    expect(requestedAmountAtPrice('2', thirds, 3)).toBe('6');
    expect(requestedAmountAtPrice('1000', thirds, 3)).toBe('3000');
  });
});

describe('priceFromAmounts', () => {
  it('works out the price either way round', () => {
    expect(priceFromAmounts('28', '33.6', true)).toBe('1.2');
    expect(priceFromAmounts('28', '33.6', false)).toBe('0.833333333333');
  });
});

describe('very small prices', () => {
  // 1 mojo for 16 quadrillion tokens.
  const tiny = () => {
    const swap = summarySwap({
      maker: [side(usdc, 16)],
      taker: [side(xch, 1)],
    });
    if (!swap) throw new Error('expected a swap');
    swap.offered.amount = BigNumber('16000000000000000');
    return formatQuote(quoteFor(swap, true));
  };
  const shown = `0.${'0'.repeat(28)}63 XCH per USDC`;

  it('shows a price below 20 decimal places', () => {
    expect(tiny()).toBe(shown);
  });

  it('shows it in a webview that formats at most 20 decimal places', () => {
    const format = vi
      .spyOn(Number.prototype, 'toLocaleString')
      .mockImplementation(() => {
        throw new RangeError('maximumFractionDigits value is out of range.');
      });
    expect(tiny()).toBe(shown);
    expect(format).toHaveBeenCalled();
    format.mockRestore();
  });

  it('survives being worked out, turned round and applied', () => {
    // 0.001 XCH for 10 billion tokens.
    const value = priceFromAmounts('10000000000', '0.001', true);
    expect(value).toBe('0.0000000000001');
    expect(priceFromAmounts('16000000000000000', '0.000000000001', true)).toBe(
      `0.${'0'.repeat(28)}63`,
    );
    const large = flippedPrice({ value, quoteIsRequested: true });
    expect(large.value).toBe('10000000000000');
    for (const price of [{ value, quoteIsRequested: true }, large]) {
      expect(requestedAmountAtPrice('20000000000', price, 12)).toBe('0.002');
    }
  });

  it('keeps the amount following a price turned round to a tiny one', () => {
    const price = flippedPrice({
      value: '5000000000000',
      quoteIsRequested: true,
    });
    expect(price.value).toBe('0.0000000000002');
    const next = applyOfferPrice(state('2', '', price));
    expect(next.requested.tokens[0].amount).toBe('10000000000000');
  });
});

describe('flippedPrice', () => {
  it('returns to the same price without changing the amount', () => {
    const typed = { value: '3', quoteIsRequested: false };
    const once = flippedPrice(typed);
    expect(once).toMatchObject({
      value: '0.333333333333',
      quoteIsRequested: true,
    });
    const twice = flippedPrice(once);
    expect(twice).toMatchObject(typed);
    for (const price of [typed, once, twice]) {
      expect(requestedAmountAtPrice('20', price, 3)).toBe('6.667');
    }
  });

  it('stays empty without a price', () => {
    expect(flippedPrice({ value: '', quoteIsRequested: true })).toEqual({
      value: '',
      quoteIsRequested: false,
    });
  });
});

describe('formatQuote', () => {
  it.each([
    ['0.00000000123456', '0.00000000123456 XCH per USDC'],
    ['0.0000000000001', '0.0000000000001 XCH per USDC'],
    [`5${'0'.repeat(24)}`, `5${'0'.repeat(24)} XCH per USDC`],
    ['0.0123456789', '0.0123457 XCH per USDC'],
    ['1234567.891', '1,234,567.89 XCH per USDC'],
  ])('shows %s as %s', (value, shown) => {
    expect(
      formatQuote({ value: BigNumber(value), base: 'USDC', quote: 'XCH' }),
    ).toBe(shown);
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
      amounts: { offered: '28', requested: '33.6' },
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

  it('stops pricing once there is a second token', () => {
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
    expect(next.price).toBeNull();
    expect(next.requested.tokens[0].amount).toBe('33.6');
  });

  it("doesn't carry a price over to another token", () => {
    const current = state('28', '33.6', {
      value: '1.2',
      quoteIsRequested: true,
    });
    const other = [{ asset_id: 'b'.repeat(64), amount: '' }];
    const requested = applyOfferPrice(
      { ...current, requested: { ...current.requested, tokens: other } },
      current,
    );
    expect(requested.price).toBeNull();
    expect(requested.requested.tokens[0].amount).toBe('');

    const offered = applyOfferPrice(
      { ...current, offered: { ...current.offered, tokens: other } },
      current,
    );
    expect(offered.price).toBeNull();
    expect(offered.requested.tokens[0].amount).toBe('33.6');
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
