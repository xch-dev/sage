import { PriceContext } from '@/contexts/PriceContext';
import { useContext } from 'react';
import { NumberFormat } from './NumberFormat';

/**
 * Roughly what an amount of a token is worth, or nothing if its price isn't known or price
 * lookups are off, so that an unknown value is never shown as zero.
 */
export function FiatAmount({
  assetId,
  amount,
}: {
  assetId: string | null;
  /** In the token's own units, not mojos. */
  amount: string;
}) {
  const prices = useContext(PriceContext);
  if (!prices?.fiatCurrency || !(prices.getPriceInFiat(assetId) > 0)) {
    return null;
  }

  return (
    <NumberFormat
      value={prices.getBalanceInFiat(assetId, amount)}
      style='currency'
      currency={prices.fiatCurrency}
    />
  );
}
