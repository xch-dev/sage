import { FileSignature } from 'lucide-react';
import type { ReactNode } from 'react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'signCoinSpends' }>;
  appName: string;
}

type Input = Props['approval']['summary']['inputs'][number];
type Output = Input['outputs'][number];

function assetLabel(asset: Input['asset']) {
  if (!asset) return 'XCH';
  if (asset.kind === 'token' && !asset.assetId) return asset.ticker ?? 'XCH';

  // The name can be anything, such as that of another asset.
  const kind = asset.kind === 'token' ? 'CAT' : asset.kind.toUpperCase();
  return `${kind} ${asset.ticker ?? asset.name ?? asset.assetId ?? ''}`;
}

function Warning({ children }: { children: ReactNode }) {
  return (
    <div className='rounded-lg border border-amber-500/30 bg-amber-500/10 p-2 text-xs text-foreground'>
      {children}
    </div>
  );
}

/** Only an odd amount is the singleton itself. Anything else it creates is XCH. */
function createsXch(input: Input, output: Output) {
  return (
    input.asset !== null &&
    input.asset.kind !== 'token' &&
    BigInt(output.amount) % 2n === 0n
  );
}

function OutputDetails({
  input,
  output,
  title,
  isSpent = false,
}: {
  input: Input;
  output: Output;
  title: string;
  /** Whether the transaction spends it again, so nobody keeps it. */
  isSpent?: boolean;
}) {
  return (
    <div className='space-y-1 rounded-md border px-2 py-2'>
      <div className='text-[11px] font-medium uppercase tracking-wide text-muted-foreground'>
        {title}
        {createsXch(input, output) ? ' · XCH' : ''}
        {isSpent
          ? ' · Spent again'
          : output.burning
            ? ' · Burn'
            : output.receiving
              ? ' · Receiving'
              : ''}
      </div>
      <ApprovalDetailRow label='Amount' value={String(output.amount)} />
      {output.purpose === 'trade' ? (
        <ApprovalDetailRow label='To' value='Whoever completes the trade' />
      ) : (
        <ApprovalDetailRow
          label='To'
          value={output.clawback?.receiverAddress ?? output.address}
          mono
          breakAll
        />
      )}
      {output.clawback ? (
        <>
          <ApprovalDetailRow
            label='Can be taken back by'
            value={output.clawback.senderAddress}
            mono
            breakAll
          />
          <Warning>
            Until it&apos;s claimed, somebody else can take this back.
          </Warning>
        </>
      ) : null}
      {output.isRecoverable ? (
        <Warning>
          Others can take over this profile, along with everything it holds.
        </Warning>
      ) : null}
    </div>
  );
}

export function SignCoinSpendsApprovalCard({ approval, appName }: Props) {
  const { summary } = approval;
  const spentCoinIds = new Set(summary.inputs.map((input) => input.coinId));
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

      <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
        <ApprovalDetailRow label='Inputs' value={summary.inputs.length} />
        <ApprovalDetailRow label='Fee' value={String(summary.fee)} />
        {isFeeUndeclared ? (
          <>
            <ApprovalDetailRow
              label='Declared fee'
              value={String(summary.declaredFee)}
            />
            <Warning>
              The fee this transaction actually pays differs from the fee it
              declares.
            </Warning>
          </>
        ) : null}
      </div>

      <div className='space-y-3'>
        {summary.inputs.map((input, inputIndex) => (
          <div
            key={input.coinId}
            className='space-y-2 rounded-xl border bg-background/70 p-3'
          >
            <div className='break-words text-xs font-semibold uppercase tracking-wide text-muted-foreground'>
              Input {inputIndex + 1} · {assetLabel(input.asset)}
            </div>
            {input.asset?.isRevocable ? (
              <Warning>
                The issuer can take this token back at any time.
              </Warning>
            ) : null}
            <ApprovalDetailRow label='Amount' value={String(input.amount)} />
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
                <OutputDetails
                  key={output.coinId}
                  input={input}
                  output={output}
                  title={`Output ${outputIndex + 1}`}
                  isSpent={spentCoinIds.has(output.coinId)}
                />
              ))}
            </div>
          </div>
        ))}

        {summary.unguaranteedPayments.map((input) => (
          <div
            key={input.coinId}
            className='space-y-2 rounded-xl border bg-background/70 p-3'
          >
            <div className='break-words text-xs font-semibold uppercase tracking-wide text-muted-foreground'>
              Not guaranteed · {assetLabel(input.asset)}
            </div>
            <Warning>
              This payment isn&apos;t guaranteed. You might not receive it, even
              after you sign.
            </Warning>
            {input.asset?.isRevocable ? (
              <Warning>
                The issuer can take this token back at any time.
              </Warning>
            ) : null}
            {input.outputs.map((output) => (
              <OutputDetails
                key={output.coinId}
                input={input}
                output={output}
                title='Payment'
              />
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}
