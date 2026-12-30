import { Handshake } from 'lucide-react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { formatMojos, parseMojos } from './fee';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';
import { formatTimestamp } from './text';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'createOffer' }>;
  appName: string;
}

export type OfferAsset = Props['approval']['summary']['offered'][number];

const KIND_LABELS: Record<OfferAsset['kind'], string> = {
  xch: 'XCH',
  cat: 'CAT',
  nft: 'NFT',
  option: 'Option',
};

function assetName(asset: OfferAsset) {
  if (asset.kind === 'xch') return asset.ticker ?? 'XCH';
  if (asset.kind === 'cat') return asset.ticker ?? asset.name ?? 'Unknown CAT';
  return asset.name ?? `Unknown ${KIND_LABELS[asset.kind]}`;
}

function formatAmount(mojos: string, precision: number) {
  return formatMojos(BigInt(mojos), precision);
}

export function assetAmount(asset: OfferAsset, mojos = asset.amount) {
  const amount = formatAmount(mojos, asset.precision);
  if (asset.kind === 'nft' || asset.kind === 'option') return amount;

  // An asset posing as XCH gets no unit, so its amount cannot read as "1 XCH".
  const unit =
    asset.kind === 'xch'
      ? (asset.ticker ?? 'XCH')
      : asset.impersonatesXch
        ? null
        : asset.ticker;
  const formatted = unit ? `${amount} ${unit}` : amount;

  return asset.precisionKnown
    ? formatted
    : `${formatted} (precision unknown, assuming ${asset.precision} decimals)`;
}

export function AssetList({
  title,
  assets,
}: {
  title: string;
  assets: OfferAsset[];
}) {
  return (
    <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
      <div className='text-xs font-semibold uppercase tracking-wide text-muted-foreground'>
        {title}
      </div>

      {assets.length === 0 ? (
        <div className='text-sm text-muted-foreground'>Nothing</div>
      ) : (
        assets.map((asset, index) => (
          <div
            key={`${asset.assetId ?? 'xch'}-${index}`}
            className='space-y-1 rounded-md border px-2 py-2'
          >
            <div className='flex flex-wrap items-center gap-2'>
              <ApprovalMetaPill>{KIND_LABELS[asset.kind]}</ApprovalMetaPill>
              <div className='min-w-0 break-all text-sm font-medium'>
                {assetName(asset)}
              </div>
            </div>
            {asset.revocationAddress ? (
              <div className='rounded-lg border border-amber-500/30 bg-amber-500/10 p-2 text-xs text-foreground'>
                This token can be taken back at any time, even after you receive
                it. Usually only the issuer can do that, but check that you
                trust whoever has this address:
                <div className='mt-1 break-all font-mono'>
                  {asset.revocationAddress}
                </div>
              </div>
            ) : null}
            {asset.impersonatesXch ? (
              <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive'>
                This is not XCH. It is {asset.kind === 'option' ? 'an' : 'a'}{' '}
                {KIND_LABELS[asset.kind]} whose name or ticker looks like XCH.
                Check the
                {asset.kind === 'cat'
                  ? ' asset'
                  : ` ${KIND_LABELS[asset.kind]}`}{' '}
                ID before approving.
              </div>
            ) : null}
            <ApprovalDetailRow label='Amount' value={assetAmount(asset)} />
            {asset.royalty !== '0' ? (
              <>
                <ApprovalDetailRow
                  label='NFT royalties'
                  value={assetAmount(asset, asset.royalty)}
                />
                <ApprovalDetailRow
                  label='Total spent'
                  value={assetAmount(asset, asset.total)}
                />
              </>
            ) : null}
            {asset.kind === 'xch' || asset.kind === 'cat' ? (
              <ApprovalDetailRow
                label='Mojos'
                value={asset.total}
                mono
                breakAll
              />
            ) : null}
            {asset.assetId ? (
              <ApprovalDetailRow
                label={
                  asset.kind === 'cat'
                    ? 'Asset ID'
                    : `${KIND_LABELS[asset.kind]} ID`
                }
                value={asset.assetId}
                mono
                breakAll
              />
            ) : null}
          </div>
        ))
      )}
    </div>
  );
}

export function CreateOfferApprovalCard({ approval, appName }: Props) {
  const { summary } = approval;

  return (
    <div className='space-y-3'>
      <div className='flex items-start gap-3'>
        <div className='rounded-xl border bg-background p-2 text-muted-foreground'>
          <Handshake className='h-4 w-4' />
        </div>

        <div className='min-w-0 flex-1'>
          <div className='flex flex-wrap items-center gap-2'>
            <div className='text-sm font-medium'>Create offer</div>
            <ApprovalMetaPill>Wallet</ApprovalMetaPill>
          </div>

          <div className='mt-1 text-xs text-muted-foreground'>
            {appName} wants your wallet to create and sign an offer. Coins for
            the offered assets are reserved until the offer is taken or
            cancelled, and the offer is listed on the Offers page.
            {summary.offered.some((asset) => asset.royalty !== '0')
              ? ' The NFTs you request charge royalties, which are paid on top of what you offer.'
              : null}
          </div>
        </div>
      </div>

      <AssetList title='You offer' assets={summary.offered} />
      <AssetList title='You request' assets={summary.requested} />

      <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
        <ApprovalDetailRow
          label='Fee'
          value={`${parseMojos(summary.fee)?.xch ?? summary.fee} ${summary.feeTicker}`}
        />
        {summary.reservesCoins ? (
          <>
            <ApprovalDetailRow
              label='Fee to set coins aside'
              value={`${parseMojos(summary.preSplitFee ?? '0')?.xch ?? summary.preSplitFee} ${summary.feeTicker}`}
            />
            <div className='text-xs text-muted-foreground'>
              This vault first moves what you offer into coins that are set
              aside for the offer, in a separate transaction. The offer
              can&apos;t be taken until that&apos;s confirmed.
            </div>
          </>
        ) : summary.preSplitFee !== null ? (
          <>
            <ApprovalDetailRow
              label='Split fee'
              value={`${parseMojos(summary.preSplitFee)?.xch ?? summary.preSplitFee} ${summary.feeTicker}, if needed`}
            />
            <div className='text-xs text-muted-foreground'>
              The XCH and CAT coins this offer spends are first split into the
              exact amounts it spends, in a separate transaction, so the rest of
              your balance stays spendable. The split fee is only paid if your
              coins don&apos;t already match. The offer can&apos;t be taken
              until the split is confirmed.
            </div>
          </>
        ) : null}
        <ApprovalDetailRow
          label='Expires'
          value={
            summary.expiresAtSecond !== null
              ? formatTimestamp(summary.expiresAtSecond)
              : 'Never expires'
          }
        />
      </div>
    </div>
  );
}
