import { Handshake } from 'lucide-react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import {
  AssetList,
  assetAmount,
  formatExpiry,
} from './CreateOfferApprovalCard';
import { parseMojos } from './fee';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'createPartialOffer' }>;
  appName: string;
}

function formatFee(mojos: string) {
  return `${parseMojos(mojos)?.xch ?? mojos} XCH`;
}

export function CreatePartialOfferApprovalCard({ approval, appName }: Props) {
  const { summary } = approval;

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
            {appName} wants your wallet to create a partial offer. The offered
            amount is locked on chain as soon as you approve this. Anyone with
            the offer can then take a part of it at the same price, until
            nothing is left or you cancel it on the Offers page.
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
          The asset you request is revocable, so its issuer can take it back at
          any time.
          <div className='mt-1 break-all font-mono'>
            {summary.requestedRevocationAddress}
          </div>
        </div>
      ) : null}

      <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
        <ApprovalDetailRow
          label='Smallest fill'
          value={assetAmount(
            summary.requested,
            summary.minRequestAmount ?? '1',
          )}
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
              ? `${formatExpiry(summary.expiresAtSecond)}. Cancel it after that to take back what is left.`
              : 'Never expires'
          }
        />
      </div>
    </div>
  );
}
