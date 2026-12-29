import { FileSignature } from 'lucide-react';
import type { ReactNode } from 'react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { formatMojos, formatXch } from './fee';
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

type Input = Props['approval']['summary']['inputs'][number];
type Output = Input['outputs'][number];

function isXch(asset: Input['asset']) {
  return asset?.kind === 'token' && !asset.assetId;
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
  ticker,
  isSpent = false,
}: {
  input: Input;
  output: Output;
  title: string;
  ticker: string;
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
            : output.purpose === 'vault_marker'
              ? ' · Lets your recovery key find this vault'
              : output.receiving
                ? ' · Your address'
                : ''}
      </div>
      <ApprovalDetailRow
        label='Amount'
        value={
          createsXch(input, output)
            ? `${formatMojos(BigInt(output.amount), 12)} ${ticker}`
            : assetAmount(input.asset, output.amount)
        }
      />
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
  const xchAmount = (mojos: string | number) =>
    `${formatMojos(BigInt(mojos), 12)} ${approval.ticker}`;
  const spentCoinIds = new Set(summary.inputs.map((input) => input.coinId));
  const unidentifiedCoinIds = new Set(
    summary.unidentified.map((coin) => coin.coinId),
  );
  const xchTicker = approval.ticker;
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
        Coins shown coming to you may not exist. Payments marked as not
        guaranteed can be left out. Sage can&apos;t total what leaves your wallet
        or show every way a token can be spent.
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
            <Warning>
              The fee this transaction actually pays differs from the fee it
              declares.
            </Warning>
          </>
        ) : null}
        {summary.unidentified.length > 0 ? (
          <Warning>
            Sage can&apos;t identify the following, so it could be worth more
            than the {xchTicker} shown. Coins that Sage doesn&apos;t recognize
            can be tokens, NFTs, or anything else. Only approve this if you know
            what they are.
          </Warning>
        ) : null}
        {summary.unidentified.length > 3 ? (
          <ApprovalDetailRow
            label='Unidentified coins'
            value={summary.unidentified.length}
          />
        ) : null}
        {summary.unidentified.length > 0 ? (
          <ul
            className={`space-y-2 ${summary.unidentified.length > 3 ? 'max-h-52 overflow-y-auto pr-1' : ''}`}
            tabIndex={summary.unidentified.length > 3 ? 0 : undefined}
          >
            {summary.unidentified.map(({ coinId, amount }) => (
              <li key={coinId} className='space-y-1'>
                <ApprovalDetailRow
                  label={xchTicker}
                  value={formatXch(amount)}
                />
                <ApprovalDetailRow
                  label='Coin ID'
                  value={coinId}
                  mono
                  breakAll
                />
              </li>
            ))}
          </ul>
        ) : null}
        {summary.unaccounted.length > 0 ? (
          <Warning>
            If you approve this, you could lose the following. It isn&apos;t
            certain where it goes.
          </Warning>
        ) : null}
        {summary.unaccounted.map(({ asset, amount }) => (
          <div key={asset?.assetId ?? 'xch'} className='space-y-1'>
            <ApprovalDetailRow
              label={assetLabel(asset)}
              value={assetAmount(asset, amount)}
              breakAll
            />
            {asset?.assetId ? (
              <ApprovalDetailRow
                label='Asset ID'
                value={asset.assetId}
                mono
                breakAll
              />
            ) : null}
          </div>
        ))}
      </div>

      <div className='space-y-3'>
        {summary.inputs.map((input, inputIndex) => (
          <div
            key={input.coinId}
            className='space-y-2 rounded-xl border bg-background/70 p-3'
          >
            <div className='break-words text-xs font-semibold uppercase tracking-wide text-muted-foreground'>
              Input {inputIndex + 1} ·{' '}
              {isXch(input.asset) && unidentifiedCoinIds.has(input.coinId)
                ? 'Unidentified'
                : assetLabel(input.asset)}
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
            {input.asset?.isRevocable ? (
              <Warning>
                The issuer can take this token back at any time.
              </Warning>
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
                <OutputDetails
                  key={output.coinId}
                  input={input}
                  ticker={approval.ticker}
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
                  ticker={approval.ticker}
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
