import {
  OfferRecordStatus,
  OfferSummary,
  PartialOfferSummary,
} from '@/bindings';
import { NumberFormat } from '@/components/NumberFormat';
import { formatTimestamp, fromMojos } from '@/lib/utils';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { AlertTriangle, InfoIcon, PieChart } from 'lucide-react';
import { LabeledItem } from './LabeledItem';
import { PartialOfferProgress } from './PartialOfferProgress';
import { Alert, AlertDescription, AlertTitle } from './ui/alert';
import { Card, CardContent, CardHeader, CardTitle } from './ui/card';

export interface PartialOfferDetailsProps {
  summary: OfferSummary;
  partial: PartialOfferSummary;
  /** The status of the wallet's own offer, if it's one. */
  status?: OfferRecordStatus;
}

function blockLabel(height: number): string {
  return t`Block ${height}`;
}

/** The progress, terms, and fills of a partial offer. */
export function PartialOfferDetails({
  summary,
  partial,
  status,
}: PartialOfferDetailsProps) {
  const walletState = useWalletState();
  const offered = summary.maker[0]?.asset;
  const requested = summary.taker[0]?.asset;
  const offeredTicker = offered?.ticker ?? offered?.name ?? t`Unknown`;
  const requestedTicker = requested?.ticker ?? requested?.name ?? t`Unknown`;

  return (
    <Card>
      <CardHeader className='pb-2'>
        <CardTitle className='text-lg font-medium flex items-center'>
          <PieChart className='mr-2 h-5 w-5' aria-hidden='true' />
          <Trans>Partial Fills</Trans>
        </CardTitle>
        <p className='text-sm text-muted-foreground'>
          <Trans>
            This offer can be taken a part at a time, at the same price, until
            nothing is left.
          </Trans>
        </p>
      </CardHeader>
      <CardContent className='flex flex-col gap-4'>
        {!partial.is_verified && (
          <Alert variant='warning'>
            <AlertTriangle className='h-4 w-4' aria-hidden='true' />
            <AlertTitle>
              <Trans>Terms not known yet</Trans>
            </AlertTitle>
            <AlertDescription>
              <Trans>
                This offer was found on chain, so what it requests can&apos;t be
                checked until you import its offer string or it&apos;s first
                filled. It can&apos;t be copied or cancelled until then.
              </Trans>
            </AlertDescription>
          </Alert>
        )}

        {status === 'expired' && partial.coin_id !== null && (
          <Alert>
            <InfoIcon className='h-4 w-4' aria-hidden='true' />
            <AlertTitle>
              <Trans>Expired</Trans>
            </AlertTitle>
            <AlertDescription>
              <Trans>
                What&apos;s left becomes spendable a few minutes after the offer
                expires. Sage reclaims it when a transaction you confirm needs
                it, or you can reclaim it now.
              </Trans>
            </AlertDescription>
          </Alert>
        )}

        <PartialOfferProgress partial={partial} asset={offered} />

        <div className='grid grid-cols-1 md:grid-cols-3 gap-4'>
          {offered && (
            <LabeledItem label={t`Remaining`} content={null}>
              <div className='text-sm'>
                <NumberFormat
                  value={fromMojos(
                    partial.remaining_offered_amount,
                    offered.precision,
                  )}
                  minimumFractionDigits={0}
                  maximumFractionDigits={offered.precision}
                />{' '}
                {offeredTicker}
              </div>
            </LabeledItem>
          )}

          {requested && partial.min_requested_amount !== null && (
            <LabeledItem label={t`Smallest Fill`} content={null}>
              <div className='text-sm'>
                <NumberFormat
                  value={fromMojos(
                    partial.min_requested_amount,
                    requested.precision,
                  )}
                  minimumFractionDigits={0}
                  maximumFractionDigits={requested.precision}
                />{' '}
                {requestedTicker}
              </div>
            </LabeledItem>
          )}

          {partial.required_fee !== null && (
            <LabeledItem label={t`Required Fee Per Fill`} content={null}>
              <div className='text-sm'>
                <NumberFormat
                  value={fromMojos(
                    partial.required_fee,
                    walletState.sync.unit.precision,
                  )}
                  minimumFractionDigits={0}
                  maximumFractionDigits={walletState.sync.unit.precision}
                />{' '}
                {walletState.sync.unit.ticker}
              </div>
            </LabeledItem>
          )}
        </div>

        {partial.fills.length > 0 && offered && requested && (
          <div className='flex flex-col gap-2'>
            <div className='text-sm font-medium'>
              <Trans>Fills</Trans>
            </div>
            <ul className='flex flex-col divide-y divide-border rounded-lg border'>
              {partial.fills.map((fill) => (
                <li
                  key={fill.coin_id}
                  className='flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-3 py-2 text-sm'
                >
                  <span>
                    <NumberFormat
                      value={fromMojos(fill.offered_amount, offered.precision)}
                      minimumFractionDigits={0}
                      maximumFractionDigits={offered.precision}
                    />{' '}
                    {offeredTicker}
                    {' → '}
                    <NumberFormat
                      value={fromMojos(
                        fill.requested_amount,
                        requested.precision,
                      )}
                      minimumFractionDigits={0}
                      maximumFractionDigits={requested.precision}
                    />{' '}
                    {requestedTicker}
                  </span>
                  <span className='text-muted-foreground'>
                    {fill.timestamp
                      ? formatTimestamp(fill.timestamp, 'short', 'short')
                      : blockLabel(fill.height)}
                  </span>
                </li>
              ))}
            </ul>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
