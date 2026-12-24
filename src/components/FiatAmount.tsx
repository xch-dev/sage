import { useFiatValue } from '@/hooks/useFiatValue';
import { NumberFormat } from './NumberFormat';

/** Roughly what an amount of a token is worth, or nothing if that isn't known. */
export function FiatAmount({
  assetId,
  amount,
}: {
  assetId: string | null;
  /** In the token's own units, not mojos. */
  amount: string;
}) {
  const fiat = useFiatValue(assetId, amount);
  if (!fiat) return null;

  return (
    <NumberFormat
      value={fiat.value}
      style='currency'
      currency={fiat.currency}
    />
  );
}
