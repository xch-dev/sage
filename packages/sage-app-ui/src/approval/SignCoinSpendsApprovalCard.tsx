import { FileSignature } from 'lucide-react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { formatMojos } from './fee';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'signCoinSpends' }>;
  appName: string;
}

type Asset = NonNullable<
  Props['approval']['summary']['inputs'][number]['asset']
>;

function assetLabel(asset: Asset | null) {
  if (!asset) return 'Unknown coin';
  if (asset.impersonatesXch) return 'Not XCH';
  const label = asset.ticker ?? asset.name;
  if (asset.kind === 'token') return label ?? 'Unnamed token';
  const kind = asset.kind === 'option' ? 'Option' : asset.kind.toUpperCase();
  return label ? `${kind} “${label}”` : kind;
}

/** An amount with its unit, or in mojos if what the coin holds isn't known. */
function assetAmount(asset: Asset | null, amount: string | number) {
  if (!asset) return `${amount} mojos`;
  if (asset.kind !== 'token') return String(amount);

  const formatted = formatMojos(BigInt(amount), asset.precision);
  // An asset posing as XCH gets no unit, so its amount cannot read as "1 XCH".
  const unit = asset.impersonatesXch ? null : asset.ticker;
  return unit ? `${formatted} ${unit}` : formatted;
}

export function SignCoinSpendsApprovalCard({ approval, appName }: Props) {
  const { summary } = approval;
  const xchAmount = (mojos: string | number) =>
    `${formatMojos(BigInt(mojos), 12)} ${approval.ticker}`;
  const isFeeUndeclared = String(summary.fee) !== String(summary.declaredFee);

  return (
    <div className='space-y-3'>
      <div className='flex items-start gap-3'>
        <div className='rounded-xl border bg-background p-2 text-muted-foreground'>
          <FileSignature className='h-4 w-4' />
        </div>

        <div className='min-w-0 flex-1'>
          <div className='flex flex-wrap items-center gap-2'>
            <div className='text-sm font-medium'>Sign coin spends</div>
            <ApprovalMetaPill>Wallet</ApprovalMetaPill>
            {approval.partialSign ? (
              <ApprovalMetaPill>Partial signature</ApprovalMetaPill>
            ) : null}
          </div>

          <div className='mt-1 text-xs text-muted-foreground'>
            {appName} wants your wallet to sign a custom transaction. Review
            every input and output before approving.
          </div>
        </div>
      </div>

      <div className='rounded-xl border border-amber-500/30 bg-amber-500/10 p-3 text-xs text-amber-700 dark:text-amber-300'>
        This list can be misleading. Coins shown coming to you may not exist, or
        may be left out when the transaction is sent. Sage can&apos;t total what
        leaves your wallet, or guarantee that coins end up where it says here.
        The transaction can also set conditions that aren&apos;t shown. Approve
        it only if you trust {appName} and know what this transaction is for.
      </div>

      <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
        <ApprovalDetailRow label='Inputs' value={summary.inputs.length} />
        <ApprovalDetailRow label='Fee' value={xchAmount(summary.fee)} />
        {isFeeUndeclared ? (
          <>
            <ApprovalDetailRow
              label='Declared fee'
              value={xchAmount(summary.declaredFee)}
            />
            <div className='rounded-lg border border-amber-500/30 bg-amber-500/10 p-2 text-xs text-amber-700 dark:text-amber-300'>
              The fee this transaction actually pays differs from the fee it
              declares.
            </div>
          </>
        ) : null}
      </div>

      <div className='space-y-3'>
        {summary.inputs.map((input, inputIndex) => (
          <div
            key={input.coinId}
            className='space-y-2 rounded-xl border bg-background/70 p-3'
          >
            <div className='text-xs font-semibold uppercase tracking-wide text-muted-foreground'>
              Input {inputIndex + 1} · {assetLabel(input.asset)}
            </div>
            <ApprovalDetailRow
              label='Amount'
              value={assetAmount(input.asset, input.amount)}
            />
            {input.asset?.assetId ? (
              <ApprovalDetailRow
                label={input.asset.kind === 'token' ? 'Asset ID' : 'ID'}
                value={input.asset.assetId}
                mono
                breakAll
              />
            ) : null}
            {input.asset?.impersonatesXch ? (
              <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive'>
                This is not XCH. Its name or ticker looks like XCH. Check the
                asset ID before approving.
              </div>
            ) : null}
            <ApprovalDetailRow
              label='From'
              value={input.address}
              mono
              breakAll
            />
            <ApprovalDetailRow
              label='Coin ID'
              value={input.coinId}
              mono
              breakAll
            />

            <div className='space-y-2 border-t pt-2'>
              {input.outputs.map((output, outputIndex) => (
                <div
                  key={output.coinId}
                  className='space-y-1 rounded-md border px-2 py-2'
                >
                  <div className='text-[11px] font-medium uppercase tracking-wide text-muted-foreground'>
                    Output {outputIndex + 1}
                    {output.burning
                      ? ' · Burn'
                      : output.receiving
                        ? ' · Your address'
                        : ''}
                  </div>
                  <ApprovalDetailRow
                    label='Amount'
                    value={assetAmount(input.asset, output.amount)}
                  />
                  <ApprovalDetailRow
                    label='To'
                    value={output.address}
                    mono
                    breakAll
                  />
                </div>
              ))}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
