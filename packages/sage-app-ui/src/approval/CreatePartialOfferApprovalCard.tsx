import { Handshake } from 'lucide-react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import {
  AssetList,
  assetAmount,

} from './CreateOfferApprovalCard';
import { formatTimestamp } from './text';
import { formatMojos } from './fee';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'createPartialOffer' }>;
  appName: string;
}

export function CreatePartialOfferApprovalCard({ approval, appName }: Props) {
  const { summary } = approval;
  const formatFee = (mojos: string) =>
    `${formatMojos(BigInt(mojos), summary.feePrecision)} ${summary.feeTicker}`;

  return (
    <div className='space-y-3'>
      <div className='flex items-start gap-3'>
        <div className='rounded-xl border bg-background p-2 text-muted-foreground'>
          <Handshake className='h-4 w-4' />
        </div>

        <div className='min-w-0 flex-1'>
          <div className='flex flex-wrap items-center gap-2'>
            <div className='text-sm font-medium'>Create partial offer</div>
            <ApprovalMetaPill>Wallet</ApprovalMetaPill>
          </div>

          <div className='mt-1 text-xs text-muted-foreground'>
            {appName} wants to create a partial offer. Approval submits a
            transaction that locks your funds once confirmed. Anyone with the
            offer can fill part of it. The requested amount sets the price.
            Payment is not guaranteed.
          </div>
        </div>
      </div>

      <AssetList title='You offer' assets={[summary.offered]} />
      <AssetList
        title='You request for all of it'
        assets={[summary.requested]}
      />

      {summary.requestedRevocationAddress !== null ? (
        <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive'>
          This token is revocable. Sage cannot verify payment, so you cannot
          approve this offer. Whoever controls this address can take the tokens
          back.
          <div className='mt-1 break-all font-mono'>
            {summary.requestedRevocationAddress}
          </div>
        </div>
      ) : null}

      <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
        <ApprovalDetailRow
          label='Smallest fill'
          value={assetAmount(summary.requested, summary.smallestFill)}
        />
        {summary.requiredFee !== null ? (
          <ApprovalDetailRow
            label='Fee per fill'
            value={`${formatFee(summary.requiredFee)}, paid by the taker`}
          />
        ) : null}
        <ApprovalDetailRow label='Fee' value={formatFee(summary.fee)} />
        <ApprovalDetailRow
          label='Expires'
          value={
            summary.expiresAtSecond !== null
              ? `${formatTimestamp(summary.expiresAtSecond)}. Cancel it after that to take back what is left.`
              : 'Never expires'
          }
        />
      </div>
    </div>
  );
}
