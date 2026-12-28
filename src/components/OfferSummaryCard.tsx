import { OfferAsset, OfferRecord } from '@/bindings';
import { NumberFormat } from '@/components/NumberFormat';
import { useAssetLabel } from '@/hooks/useAssetLabel';
import { formatTimestamp, fromMojos } from '@/lib/utils';
import { offerStatusLabel } from '@/components/OfferStatusBadge';
import { hasUnknownTerms } from '@/lib/partialOffers';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { AssetIcon } from './AssetIcon';
import { MutableNftBadge } from './MutableNftBadge';
import {
  PartialOfferBadge,
  PartialOfferProgress,
} from './PartialOfferProgress';
import { SelectionState } from './SelectableCard';
import { Checkbox } from './ui/checkbox';

export interface OfferSummaryCardProps {
  record: OfferRecord;
  content: React.ReactNode;
  selectionState?: SelectionState;
}

export function OfferSummaryCard({
  record,
  content,
  selectionState = null,
}: OfferSummaryCardProps) {
  return (
    <div className='flex items-start gap-3 p-4 rounded-lg bg-card border border-border shadow'>
      {selectionState !== null && (
        <Checkbox
          checked={selectionState[0]}
          className='mt-1 shrink-0'
          aria-label={selectionState[0] ? t`Deselect offer` : t`Select offer`}
        />
      )}

      <div className='flex justify-between flex-1 min-w-0'>
        <div className='grid grid-cols-1 md:grid-cols-3 gap-4'>
          <div className='flex flex-col gap-1'>
            <div className='flex flex-wrap items-center gap-2'>
              {offerStatusLabel(record.status)}
              {record.summary.partial && (
                <PartialOfferBadge partial={record.summary.partial} />
              )}
            </div>
            <div className='text-muted-foreground text-sm'>
              {new Date(record.creation_timestamp * 1000).toLocaleString()}
            </div>
            {record.summary?.expiration_timestamp && (
              <div className='text-muted-foreground text-sm'>
                <span>
                  Expires:{' '}
                  {formatTimestamp(
                    record.summary.expiration_timestamp,
                    'short',
                    'medium',
                  )}
                </span>
              </div>
            )}
            {record.summary?.expiration_height && (
              <div className='text-muted-foreground text-sm'>
                <span>Block: {record.summary.expiration_height}</span>
              </div>
            )}
            {record.summary.partial && (
              <PartialOfferProgress
                partial={record.summary.partial}
                asset={record.summary.maker[0]?.asset}
                className='mt-1 max-w-[200px]'
              />
            )}
          </div>

          <AssetPreview label='Offered' assets={record.summary.maker} />
          <AssetPreview
            label='Requested'
            assets={record.summary.taker}
            unknownAmounts={hasUnknownTerms(record.summary)}
          />
        </div>

        {content}
      </div>
    </div>
  );
}

interface AssetPreviewProps {
  label: string;
  assets: OfferAsset[];
  unknownAmounts?: boolean;
}

function AssetPreview({
  label,
  assets,
  unknownAmounts = false,
}: AssetPreviewProps) {
  // Unnamed CATs show a token index's suggested label, as on the token list.
  const suggest = useAssetLabel();
  const shown = assets.map((entry) => ({
    ...entry,
    asset: suggest(entry.asset),
  }));
  return (
    <div className='flex flex-col gap-1 w-[125px] lg:w-[200px] xl:w-[300px]'>
      <div>{label}</div>
      {shown.map(({ amount, royalty, asset, nft_metadata_updater_kind }) => (
        <div className='flex items-center gap-2' key={asset.asset_id ?? 'xch'}>
          <AssetIcon asset={asset} size='md' />
          <div className='text-sm text-muted-foreground truncate'>
            {!unknownAmounts &&
              asset.kind !== 'nft' &&
              asset.kind !== 'option' && (
                <NumberFormat
                  value={fromMojos(
                    BigNumber(amount).plus(royalty),
                    asset.precision,
                  )}
                  minimumFractionDigits={0}
                  maximumFractionDigits={asset.precision}
                />
              )}{' '}
            {asset.name ?? asset.ticker ?? t`Unknown`}
            {unknownAmounts && (
              <>
                {' · '}
                <Trans>Unknown amount</Trans>
              </>
            )}
          </div>
          <MutableNftBadge
            kind={nft_metadata_updater_kind}
            className='shrink-0'
          />
        </div>
      ))}
    </div>
  );
}
