import { useStateSwap } from '@/hooks/useStateSwap';
import { formatNumber } from '@/i18n';
import {
  defaultQuoteIsRequested,
  flippedPrice,
  formatQuote,
  positive,
  priceAmounts,
  priceFromAmounts,
  quoteFor,
  stateSwapTokens,
} from '@/lib/offerPrice';
import { OfferPriceInput, OfferState } from '@/state';
import BigNumber from 'bignumber.js';

/** Lets the requested token of a swap be entered as a price. */
export interface SwapPriceControl {
  byPrice: boolean;
  /** The price being entered, in `unit`. */
  value: string;
  /** Such as XCH/USDC. */
  unit: string;
  /** The price the amounts give, while they're entered as amounts. */
  amountsPrice: string | null;
  /** The amount the price gives, such as 33.6 XCH, while it's entered as a price. */
  priceAmount: string | null;
  setByPrice: (byPrice: boolean) => void;
  setValue: (value: string) => void;
  /** Enters the price the other way round. */
  flip: () => void;
}

/** The price control for an offer being made, or null if it isn't a token swap. */
export function useOfferPriceControl(
  state: OfferState,
  setState: (state: Partial<OfferState>) => void,
): SwapPriceControl | null {
  const { isSwap, offeredAssetId, offeredUnit, requestedUnit, swap } =
    useStateSwap(state);
  const tokens = stateSwapTokens(state);
  if (!isSwap || !tokens) return null;

  const { price } = state;
  const offeredAmount = tokens.offered.amount.toString();
  const requestedAmount = tokens.requested.amount.toString();

  // The price the amounts give, or an empty one until both are entered.
  const priceOfAmounts = (quoteIsRequested: boolean): OfferPriceInput => {
    const value = priceFromAmounts(
      offeredAmount,
      requestedAmount,
      quoteIsRequested,
    );
    return value
      ? {
          value,
          quoteIsRequested,
          amounts: { offered: offeredAmount, requested: requestedAmount },
        }
      : { value, quoteIsRequested };
  };

  const [base, quote] = price?.quoteIsRequested
    ? [offeredUnit, requestedUnit]
    : [requestedUnit, offeredUnit];

  return {
    byPrice: !!price,
    value: price?.value ?? '',
    unit: `${quote}/${base}`,
    amountsPrice:
      swap && !price
        ? formatQuote(
            quoteFor(swap, defaultQuoteIsRequested(swap.offered.assetId)),
          )
        : null,
    priceAmount:
      positive(price?.value) && BigNumber(requestedAmount || 0).gt(0)
        ? `${formatNumber({
            value: requestedAmount,
            minimumFractionDigits: 0,
            maximumFractionDigits: 12,
          })} ${requestedUnit}`
        : null,
    setByPrice: (byPrice) =>
      byPrice
        ? setState({
            price: priceOfAmounts(defaultQuoteIsRequested(offeredAssetId)),
          })
        : setState({ price: null }),
    setValue: (value) =>
      setState({
        price: {
          value,
          quoteIsRequested:
            price?.quoteIsRequested ?? defaultQuoteIsRequested(offeredAssetId),
        },
      }),
    flip: () =>
      price &&
      setState({
        price: priceAmounts(price)
          ? flippedPrice(price)
          : priceOfAmounts(!price.quoteIsRequested),
      }),
  };
}
