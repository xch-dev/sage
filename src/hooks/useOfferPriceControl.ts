import { useStateSwap } from '@/hooks/useStateSwap';
import { formatNumber } from '@/i18n';
import {
  defaultQuoteIsRequested,
  formatQuote,
  invertedPrice,
  priceFromAmounts,
  quoteFor,
  stateSwapTokens,
} from '@/lib/offerPrice';
import { OfferState } from '@/state';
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

  const quotePriceIn = (quoteIsRequested: boolean) =>
    setState({
      price: {
        value:
          priceFromAmounts(offeredAmount, requestedAmount, quoteIsRequested) ||
          invertedPrice(price?.value),
        quoteIsRequested,
      },
    });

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
      price &&
      BigNumber(price.value || NaN).gt(0) &&
      BigNumber(requestedAmount || 0).gt(0)
        ? `${formatNumber({
            value: requestedAmount,
            minimumFractionDigits: 0,
            maximumFractionDigits: 12,
          })} ${requestedUnit}`
        : null,
    setByPrice: (byPrice) =>
      byPrice
        ? quotePriceIn(defaultQuoteIsRequested(offeredAssetId))
        : setState({ price: null }),
    setValue: (value) =>
      setState({
        price: {
          value,
          quoteIsRequested:
            price?.quoteIsRequested ?? defaultQuoteIsRequested(offeredAssetId),
        },
      }),
    flip: () => quotePriceIn(!price?.quoteIsRequested),
  };
}
