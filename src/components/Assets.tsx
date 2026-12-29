import { OfferAsset } from '@/bindings';
import { NumberFormat } from '@/components/NumberFormat';
import { formatExactMojos } from '@/lib/formatExactMojos';
import { formatTimestamp, fromMojos } from '@/lib/utils';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { AlertCircleIcon, CheckCircleIcon, XCircleIcon } from 'lucide-react';
import { AddressLabels } from './AddressLabels';
import { AssetCoin } from './AssetCoin';
import { AssetIcon } from './AssetIcon';
import { CopyButton } from './CopyButton';
import { MutableNftBadge } from './MutableNftBadge';
import { Badge } from './ui/badge';
import { Separator } from './ui/separator';
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from './ui/tooltip';

// Interface to track CAT presence in wallet
export type CatPresence = Record<string, boolean>;

export interface AssetsProps {
  assets: OfferAsset[];
  catPresence?: CatPresence;
  /** Shows the assets without amounts, for when the amounts aren't known. */
  unknownAmounts?: boolean;
  /** Keep the last mojo of an approval amount, even above JS number precision. */
  exactAmounts?: boolean;
}

export function Assets({
  assets,
  catPresence = {},
  unknownAmounts = false,
  exactAmounts = false,
}: AssetsProps) {
  return (
    <div className='flex flex-col gap-3'>
      {assets.map(
        ({
          asset,
          amount,
          royalty,
          nft_royalty,
          option_assets,
          nft_metadata_updater_kind,
        }) => (
          <div
            key={asset.asset_id ?? 'xch'}
            className='flex flex-col gap-2 rounded-lg border p-3'
          >
            <div className='flex items-center gap-2'>
              <Badge className='max-w-32 shrink-0 px-2 py-0.5 bg-blue-600 text-white'>
                <span className='truncate'>
                  {asset.ticker ??
                    (asset.kind === 'token' ? 'CAT' : asset.kind.toUpperCase())}
                </span>
              </Badge>

              <div className='min-w-0 flex-1 font-medium'>
                {!unknownAmounts &&
                  asset.kind !== 'nft' &&
                  asset.kind !== 'option' &&
                  (exactAmounts ? (
                    formatExactMojos(
                      BigNumber(amount).plus(royalty),
                      asset.precision,
                    )
                  ) : (
                    <NumberFormat
                      value={fromMojos(
                        BigNumber(amount).plus(royalty),
                        asset.precision,
                      )}
                      minimumFractionDigits={0}
                      maximumFractionDigits={asset.precision}
                    />
                  ))}{' '}
                <span className='text-sm font-medium wrap-break-word'>
                  {asset.name ?? asset.ticker ?? t`Unknown`}
                </span>
                {unknownAmounts && (
                  <span className='text-sm text-muted-foreground'>
                    {' · '}
                    <Trans>Unknown amount</Trans>
                  </span>
                )}
              </div>

              <MutableNftBadge kind={nft_metadata_updater_kind} />

              {catPresence && asset.kind === 'token' && asset.asset_id && (
                <div className='flex shrink-0 items-center gap-1'>
                  {asset.revocation_address && (
                    <p className='text-sm text-amber-500'>
                      <Trans>Revocable</Trans>
                    </p>
                  )}

                  <TooltipProvider>
                    <Tooltip>
                      <TooltipTrigger>
                        {catPresence[asset.asset_id] ? (
                          <CheckCircleIcon className='h-5 w-5 text-green-500' />
                        ) : asset.revocation_address ? (
                          <AlertCircleIcon className='h-5 w-5 text-amber-500' />
                        ) : (
                          <XCircleIcon className='h-5 w-5 text-amber-500' />
                        )}
                      </TooltipTrigger>
                      <TooltipContent>
                        {catPresence[asset.asset_id] ? (
                          <p>
                            <Trans>This CAT is already in your wallet</Trans>
                          </p>
                        ) : asset.revocation_address ? (
                          <p>
                            <Trans>This CAT can be revoked by the issuer</Trans>
                          </p>
                        ) : (
                          <p>
                            <Trans>This CAT is not in your wallet yet</Trans>
                          </p>
                        )}
                      </TooltipContent>
                    </Tooltip>
                  </TooltipProvider>
                </div>
              )}
            </div>

            <div className='flex min-w-0 items-center gap-2'>
              <AssetIcon asset={asset} size='sm' className='shrink-0' />

              {asset.asset_id && (
                <>
                  <div className='text-sm font-mono text-muted-foreground truncate'>
                    {asset.asset_id.slice(0, 10) +
                      '...' +
                      asset.asset_id.slice(-10)}
                  </div>

                  <CopyButton
                    value={asset.asset_id}
                    className='w-4 h-4 shrink-0'
                  />
                </>
              )}
            </div>

            {asset.revocation_address && (
              <div className='flex gap-1.5 items-center text-sm text-muted-foreground min-w-0'>
                <span className='truncate'>
                  {t`Revocable by`}{' '}
                  <span className='font-mono'>
                    {asset.revocation_address.slice(0, 10) +
                      '...' +
                      asset.revocation_address.slice(-10)}
                  </span>
                </span>
                <CopyButton
                  value={asset.revocation_address}
                  className='w-4 h-4'
                />
                <AddressLabels address={asset.revocation_address} compact />
              </div>
            )}

            {!nft_royalty && BigNumber(royalty).isGreaterThan(0) && (
              <div className='text-sm text-muted-foreground'>
                <Trans>Amount includes</Trans>{' '}
                <NumberFormat
                  value={fromMojos(royalty, asset.precision)}
                  minimumFractionDigits={0}
                  maximumFractionDigits={asset.precision}
                />{' '}
                <span className='truncate'>{asset.ticker ?? 'CAT'}</span>{' '}
                <Trans>royalty</Trans>
              </div>
            )}

            {nft_royalty && (
              <>
                <Separator className='my-1' />

                <div className='flex gap-1.5 items-center text-sm text-muted-foreground truncate'>
                  <span>
                    <span className='text-muted-foreground'>
                      {nft_royalty.royalty_basis_points / 100}%{' '}
                      {t`royalty to`}{' '}
                    </span>
                    <span className='font-mono'>
                      {nft_royalty.royalty_address.slice(0, 10) +
                        '...' +
                        nft_royalty.royalty_address.slice(-10)}
                    </span>
                  </span>
                  <CopyButton
                    value={nft_royalty.royalty_address}
                    className='w-4 h-4'
                  />
                  <AddressLabels
                    address={nft_royalty.royalty_address}
                    compact
                  />
                </div>
              </>
            )}

            {option_assets && (
              <>
                <Separator className='my-1' />

                <div className='flex flex-col gap-3'>
                  <div className='flex flex-col gap-2'>
                    <div className='text-md text-muted-foreground'>
                      <Trans>Underlying Asset</Trans>
                    </div>
                    <AssetCoin
                      asset={option_assets.underlying_asset}
                      amount={option_assets.underlying_amount}
                      coinId={null}
                    />
                  </div>

                  <div className='flex flex-col gap-2'>
                    <div className='text-md text-muted-foreground'>
                      <Trans>Strike Asset</Trans>
                    </div>
                    <AssetCoin
                      asset={option_assets.strike_asset}
                      amount={option_assets.strike_amount}
                      coinId={null}
                    />
                  </div>

                  <div className='flex items-center gap-2 text-md text-muted-foreground'>
                    <span
                      className={
                        option_assets.expiration_seconds <
                        Math.floor(Date.now() / 1000)
                          ? 'text-destructive'
                          : undefined
                      }
                    >
                      {option_assets.expiration_seconds <
                      Math.floor(Date.now() / 1000)
                        ? t`Expired at:`
                        : t`Expires:`}{' '}
                      {formatTimestamp(
                        option_assets.expiration_seconds,
                        'short',
                        'short',
                      )}
                    </span>
                  </div>
                </div>
              </>
            )}
          </div>
        ),
      )}
    </div>
  );
}
