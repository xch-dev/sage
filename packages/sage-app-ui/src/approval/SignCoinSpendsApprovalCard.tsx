import { FileSignature } from 'lucide-react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { formatMojos } from './fee';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'signCoinSpends' }>;
  appName: string;
}

type Total = Props['approval']['summary']['sending'][number];
type Asset = Total['asset'];

function assetLabel(asset: Asset | null) {
  if (!asset) return 'Unknown coin';
  return (
    asset.ticker ?? asset.name ?? asset.assetId ?? asset.kind.toUpperCase()
  );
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

function TotalRow({ label, total }: { label: string; total: Total }) {
  const { asset, amount } = total;

  return (
    <div className='space-y-1 rounded-md border px-2 py-2'>
      <ApprovalDetailRow
        label={label}
        value={
          <span className='font-medium'>
            {asset.kind === 'token'
              ? assetAmount(asset, amount)
              : `${asset.kind.toUpperCase()} ${asset.name ?? ''}`}
          </span>
        }
        breakAll
      />
      {asset.assetId ? (
        <ApprovalDetailRow
          label={asset.kind === 'token' ? 'Asset ID' : 'ID'}
          value={asset.assetId}
          mono
          breakAll
        />
      ) : null}
      {asset.impersonatesXch ? (
        <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive'>
          This is not XCH. Its name or ticker looks like XCH. Check the asset ID
          before approving.
        </div>
      ) : null}
    </div>
  );
}

function Totals({ summary }: { summary: Props['approval']['summary'] }) {
  const { sending, receiving, hasOtherCoins } = summary;

  return (
    <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
      <div className='text-xs font-semibold uppercase tracking-wide text-muted-foreground'>
        In total
      </div>
      {sending.length === 0 ? (
        <div className='text-sm text-muted-foreground'>
          Sage found nothing leaving your wallet.
        </div>
      ) : (
        sending.map((total) => (
          <TotalRow
            key={total.asset.assetId ?? 'xch'}
            label='You send'
            total={total}
          />
        ))
      )}
      {receiving.map((total) => (
        <TotalRow
          key={total.asset.assetId ?? 'xch'}
          label='You may receive'
          total={total}
        />
      ))}
      {receiving.length > 0 ? (
        <div className='text-xs text-muted-foreground'>
          What you may receive comes from coins your wallet doesn&apos;t
          control, so Sage can&apos;t be sure it will arrive.
        </div>
      ) : null}
      {hasOtherCoins ? (
        <div className='rounded-lg border border-amber-500/30 bg-amber-500/10 p-2 text-xs text-amber-700 dark:text-amber-300'>
          Sage doesn&apos;t recognize some of these coins as yours. If any are,
          this total leaves them out.
        </div>
      ) : null}
      <div className='text-xs text-muted-foreground'>
        This includes any fee your wallet pays. The transaction can also set
        conditions that aren&apos;t shown here.
      </div>
    </div>
  );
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

      <Totals summary={summary} />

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
                        ? ' · Receiving'
                        : output.reversible
                          ? ' · Not only yours'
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
                  {output.reversible ? (
                    <div className='text-xs text-amber-700 dark:text-amber-300'>
                      Someone else may be able to take this back, so it counts
                      as sent.
                    </div>
                  ) : null}
                </div>
              ))}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
