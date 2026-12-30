import { OfferAsset, OfferSummary } from '@/bindings';
import { formatNumber } from '@/i18n';
import { offerSwapTokens } from '@/lib/partialOffers';
import { formatAddress, fromMojos } from '@/lib/utils';
import { OfferPriceInput, OfferState, PriceAmounts } from '@/state';
import { t } from '@lingui/core/macro';
import BigNumber from 'bignumber.js';

// A price can be far smaller than the 20 decimal places BigNumber divides to.
const PreciseNumber = BigNumber.clone({
  DECIMAL_PLACES: 50,
  EXPONENTIAL_AT: 1e9,
  STRICT: false,
});

/** The most decimal places a price can have. */
export const PRICE_PRECISION = 30;

/** One side of a token swap, in whole units. */
export interface PriceSide {
  assetId: string | null;
  amount: BigNumber;
  unit: string;
}

/** A one token for one token swap, which is what a price can be given for. */
export interface SwapPrice {
  offered: PriceSide;
  requested: PriceSide;
}

/** A price in quote units per one base unit, such as 1.2 XCH per USDC. */
export interface Quote {
  value: BigNumber;
  base: string;
  quote: string;
}

/**
 * Whether a swap is quoted in the requested asset by default. XCH is the quote
 * whenever it's on one side, as marketplaces show it; otherwise the requested
 * asset is.
 */
export function defaultQuoteIsRequested(offeredAssetId: string | null) {
  return offeredAssetId !== null;
}

export function quoteFor(swap: SwapPrice, quoteIsRequested: boolean): Quote {
  const [base, quote] = quoteIsRequested
    ? [swap.offered, swap.requested]
    : [swap.requested, swap.offered];
  return {
    value: PreciseNumber(quote.amount).div(base.amount),
    base: base.unit,
    quote: quote.unit,
  };
}

function summaryAmount({ amount, royalty, asset }: OfferAsset) {
  return fromMojos(BigNumber(amount).plus(royalty), asset.precision);
}

/** A token without a ticker or name goes by its shortened asset ID. */
export function shortAssetId(assetId: string) {
  return formatAddress(assetId, 4);
}

function summaryUnit({ asset }: OfferAsset, unknown: string) {
  return (
    asset.ticker ||
    asset.name ||
    (asset.asset_id ? shortAssetId(asset.asset_id) : unknown)
  );
}

/** The swap in an offer that trades exactly one token for one other. */
export function summarySwap(
  summary: Pick<OfferSummary, 'maker' | 'taker'> &
    Partial<Pick<OfferSummary, 'partial'>>,
  unknown = '?',
): SwapPrice | null {
  // A partial offer whose terms can't be verified has no price to trust.
  if (summary.partial?.is_verified === false) return null;
  if (summary.maker.length !== 1 || summary.taker.length !== 1) return null;
  const [maker] = summary.maker;
  const [taker] = summary.taker;
  if (maker.asset.kind !== 'token' || taker.asset.kind !== 'token') {
    return null;
  }

  const offered = summaryAmount(maker);
  const requested = summaryAmount(taker);
  if (!offered.gt(0) || !requested.gt(0)) return null;

  return {
    offered: {
      assetId: maker.asset.asset_id,
      amount: offered,
      unit: summaryUnit(maker, unknown),
    },
    requested: {
      assetId: taker.asset.asset_id,
      amount: requested,
      unit: summaryUnit(taker, unknown),
    },
  };
}

/** The single token on each side of an offer being made, or null if it isn't a swap. */
export function stateSwapTokens(
  state: Pick<OfferState, 'offered' | 'requested'>,
) {
  return offerSwapTokens(state.offered, state.requested);
}

/** Decimal places for the amount input of a token, matching the offer form. */
export function tokenInputPrecision(assetId: string | null) {
  return assetId === null ? 12 : 3;
}

/** The value as a number, if it's one above zero. */
export function positive(value: string | number | null | undefined) {
  if (value === null || value === undefined || value === '') return null;
  const number = BigNumber(value);
  return number.isFinite() && number.gt(0) ? number : null;
}

/** The amounts a price stands for: those it was worked out from, or else one unit at it. */
export function priceAmounts(price: OfferPriceInput): PriceAmounts | null {
  if (price.amounts) return price.amounts;
  if (!positive(price.value)) return null;
  return price.quoteIsRequested
    ? { offered: '1', requested: price.value }
    : { offered: price.value, requested: '1' };
}

/**
 * The amount to request for an offered amount at a price, rounded up to what
 * the requested token can hold so the offer is never under the price.
 */
export function requestedAmountAtPrice(
  offeredAmount: string | number,
  price: OfferPriceInput,
  requestedPrecision: number,
): string {
  const offered = positive(offeredAmount);
  const amounts = priceAmounts(price);
  if (!offered || !amounts) return '';

  return PreciseNumber(offered)
    .times(amounts.requested)
    .div(amounts.offered)
    .decimalPlaces(requestedPrecision, BigNumber.ROUND_UP)
    .toFixed();
}

/** The price given by an offered and requested amount, or an empty string. */
export function priceFromAmounts(
  offeredAmount: string | number,
  requestedAmount: string | number,
  quoteIsRequested: boolean,
): string {
  const offered = positive(offeredAmount);
  const requested = positive(requestedAmount);
  if (!offered || !requested) return '';

  const value = quoteIsRequested
    ? PreciseNumber(requested).div(offered)
    : PreciseNumber(offered).div(requested);
  // At least 12 decimal places and 12 significant digits.
  const places = Math.min(PRICE_PRECISION, Math.max(12, 11 - (value.e ?? 0)));
  return value.decimalPlaces(places, BigNumber.ROUND_HALF_UP).toFixed();
}

/** The other way round of a price, which keeps standing for the same amounts. */
export function flippedPrice(price: OfferPriceInput): OfferPriceInput {
  const quoteIsRequested = !price.quoteIsRequested;
  const amounts = priceAmounts(price);
  if (!amounts) return { value: '', quoteIsRequested };
  return {
    value: priceFromAmounts(
      amounts.offered,
      amounts.requested,
      quoteIsRequested,
    ),
    quoteIsRequested,
    amounts,
  };
}

/**
 * Sets the requested amount of a swap from its price, when the offer is being
 * made by price. A price only lasts for the tokens it was entered for, so it
 * ends once `previous` was a different swap or the offer is no longer one.
 */
export function applyOfferPrice(
  state: OfferState,
  previous: OfferState = state,
): OfferState {
  const { price } = state;
  if (!price) return state;

  const swap = stateSwapTokens(state);
  const before = stateSwapTokens(previous);
  if (
    !swap ||
    swap.offered.asset_id !== before?.offered.asset_id ||
    swap.requested.asset_id !== before.requested.asset_id
  ) {
    return { ...state, price: null };
  }

  // Without a price there's nothing for the amount to follow, so switching to
  // a price, or clearing it, keeps the amount that was entered.
  if (!positive(price.value)) return state;

  const amount = requestedAmountAtPrice(
    swap.offered.amount.toString(),
    price,
    tokenInputPrecision(swap.requested.asset_id),
  );
  if (amount === swap.requested.amount.toString()) return state;

  return {
    ...state,
    requested: {
      ...state.requested,
      tokens: [{ ...swap.requested, amount }],
    },
  };
}

/** Enough decimal places to show six significant digits of a price. */
export function priceFractionDigits(value: BigNumber) {
  if (!value.isFinite() || value.isZero()) return 2;
  return Math.min(PRICE_PRECISION, Math.max(2, 5 - (value.e ?? 0)));
}

export function formatQuote({ value, base, quote }: Quote) {
  const digits = priceFractionDigits(value);
  const shown = formatNumber({
    value: value.decimalPlaces(digits, BigNumber.ROUND_HALF_UP),
    minimumFractionDigits: 0,
    maximumFractionDigits: digits,
  });
  return t`${shown} ${quote} per ${base}`;
}
