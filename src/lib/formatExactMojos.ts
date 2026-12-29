import BigNumber from 'bignumber.js';

/** Format integer mojos without rounding a scaled amount through a JS number. */
export function formatExactMojos(
  amount: string | number | BigNumber,
  precision: number,
) {
  const scaled = BigNumber(amount).shiftedBy(-precision);
  if (!scaled.isFinite()) return scaled.toFixed();
  const [whole, fraction] = scaled.abs().toFixed().split('.');
  const formatter = new Intl.NumberFormat(navigator.language);
  const integer = formatter.format(
    scaled.isNegative() ? (whole === '0' ? -0 : -BigInt(whole)) : BigInt(whole),
  );
  if (!fraction) return integer;
  const decimal =
    formatter.formatToParts(1.1).find((part) => part.type === 'decimal')
      ?.value ?? '.';
  return (
    integer +
    decimal +
    fraction.replace(/[0-9]/g, (digit) => formatter.format(Number(digit)))
  );
}
