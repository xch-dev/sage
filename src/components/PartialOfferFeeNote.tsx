import { PartialOfferSummary } from '@/bindings';
import { formatNumber } from '@/i18n';
import { cn, fromMojos } from '@/lib/utils';
import { useWalletState } from '@/state';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';

export interface PartialOfferFeeNoteProps {
  partial: PartialOfferSummary;
  /** The network fee that was entered, in mojos, or null if it's calculated later. */
  feeMojos: string | number | null;
  className?: string;
}

/**
 * Says what a fill of a partial offer costs in fees: the wallet pays the fee
 * that the offer requires for each fill on top of the network fee.
 */
export function PartialOfferFeeNote({
  partial,
  feeMojos,
  className,
}: PartialOfferFeeNoteProps) {
  const { unit } = useWalletState().sync;
  const required = BigNumber(partial.required_fee ?? 0);

  if (!required.gt(0)) return null;

  const format = (mojos: BigNumber) =>
    `${formatNumber({
      value: fromMojos(mojos, unit.precision),
      minimumFractionDigits: 0,
      maximumFractionDigits: unit.precision,
    })} ${unit.ticker}`;

  const requiredText = format(required);
  const totalText =
    feeMojos === null ? null : format(required.plus(feeMojos || 0));

  return (
    <p className={cn('text-sm text-muted-foreground', className)}>
      {totalText === null ? (
        <Trans>
          This offer requires a fee of {requiredText} for each fill, which is
          added to the network fee.
        </Trans>
      ) : (
        <Trans>
          This offer requires a fee of {requiredText} for each fill, which is
          added to the network fee. In total, you pay {totalText} in fees.
        </Trans>
      )}
    </p>
  );
}
