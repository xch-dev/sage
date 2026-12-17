import { Asset, PartialOfferSummary } from '@/bindings';
import { NumberFormat } from '@/components/NumberFormat';
import { partialFillPercent } from '@/lib/partialOffers';
import { cn, fromMojos } from '@/lib/utils';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Badge } from './ui/badge';

export interface PartialOfferBadgeProps {
  partial: PartialOfferSummary;
  className?: string;
}

/** Marks an offer as partial, and as unverified while its terms aren't known. */
export function PartialOfferBadge({
  partial,
  className,
}: PartialOfferBadgeProps) {
  return (
    <span className={cn('inline-flex flex-wrap items-center gap-1', className)}>
      <Badge variant='secondary'>
        <Trans>Partial</Trans>
      </Badge>
      {!partial.is_verified && (
        <Badge
          variant='outline'
          title={t`This offer was found on chain, and its terms aren't known until it's imported or filled.`}
        >
          <Trans>Unverified</Trans>
        </Badge>
      )}
    </span>
  );
}

export interface PartialOfferProgressProps {
  partial: PartialOfferSummary;
  /** The offered asset, to show the filled amounts in. */
  asset?: Asset;
  className?: string;
}

/** How much of a partial offer has been filled, as a bar and a percentage. */
export function PartialOfferProgress({
  partial,
  asset,
  className,
}: PartialOfferProgressProps) {
  const percent = partialFillPercent(partial);
  const label = t`${percent}% filled`;

  // Fills are only followed once the terms are known, so there's no progress to show yet.
  if (!partial.is_verified) {
    return (
      <div className={cn('text-xs text-muted-foreground', className)}>
        <Trans>Progress unknown</Trans>
      </div>
    );
  }

  return (
    <div className={cn('flex flex-col gap-1', className)}>
      <div
        role='progressbar'
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent}
        className='h-1.5 w-full overflow-hidden rounded-full bg-muted'
      >
        <div
          className='h-full rounded-full bg-primary transition-all'
          style={{ width: `${percent}%` }}
        />
      </div>
      <div className='text-xs text-muted-foreground'>
        {asset ? (
          <>
            <NumberFormat
              value={fromMojos(partial.filled_offered_amount, asset.precision)}
              minimumFractionDigits={0}
              maximumFractionDigits={asset.precision}
            />{' '}
            /{' '}
            <NumberFormat
              value={fromMojos(partial.total_offered_amount, asset.precision)}
              minimumFractionDigits={0}
              maximumFractionDigits={asset.precision}
            />{' '}
            {asset.ticker ?? asset.name ?? t`Unknown`} ({label})
          </>
        ) : (
          label
        )}
      </div>
    </div>
  );
}

/** The cancel dialog's wording for a partial offer, which holds its funds on chain. */
export function partialCancelText(isReclaim: boolean) {
  return isReclaim
    ? {
        title: <Trans>Reclaim funds?</Trans>,
        description: (
          <Trans>
            This offer has expired. What wasn&apos;t taken becomes spendable a
            few minutes after it expires, and Sage reclaims it when a
            transaction you confirm needs it. You can also reclaim it now, with
            a transaction.
          </Trans>
        ),
      }
    : {
        title: <Trans>Cancel partial offer?</Trans>,
        description: (
          <Trans>
            This will cancel the offer on-chain with a transaction, returning
            what hasn&apos;t been taken to your wallet.
          </Trans>
        ),
      };
}
