import { usePrices } from '@/hooks/usePrices';

/**
 * Roughly what an amount of a token is worth, or `null` if its price isn't known or price lookups
 * are off, so that an unknown value is never shown as zero.
 */
export function useFiatValue(
  assetId: string | null,
  /** In the token's own units, not mojos. */
  amount: string | undefined,
): { value: string; currency: string } | null {
  const { fiatCurrency, getPriceInFiat, getBalanceInFiat } = usePrices();
  if (!fiatCurrency || !Number(amount) || !(getPriceInFiat(assetId) > 0)) {
    return null;
  }

  return {
    value: getBalanceInFiat(assetId, amount ?? '0'),
    currency: fiatCurrency,
  };
}
