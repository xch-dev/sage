import { Wallet } from 'lucide-react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { CallerText } from './CallerText';
import { parseMojos, parseXchFee } from './fee';
import { sendXchHandleState } from './handle';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';
import { decodeHexText, formatTimestamp } from './text';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'sendXch' }>;
  appName: string;
  working: boolean;
  feeInput: string;
  onFeeInputChange: (value: string) => void;
  handleChangeAcknowledged: boolean;
  onHandleChangeAcknowledgedChange: (value: boolean) => void;
  callerTextLabel?: string;
}

export function SendXchApprovalCard({
  approval,
  appName,
  working,
  feeInput,
  onFeeInputChange,
  handleChangeAcknowledged,
  onHandleChangeAcknowledgedChange,
  callerTextLabel,
}: Props) {
  const summary = approval.summary;
  const handle = sendXchHandleState(approval);

  const amount = parseMojos(summary.amount);
  const selectedFee = parseXchFee(feeInput);
  const suggestedFee = parseMojos(summary.fee);
  const hasSuggestedFee = suggestedFee !== null && suggestedFee.mojos !== '0';
  const isUsingSuggestedFee =
    hasSuggestedFee && selectedFee?.mojos === suggestedFee.mojos;
  const hasInvalidSuggestion =
    summary.fee.trim().length > 0 && suggestedFee === null;
  const memos = summary.memos ?? [];
  return (
    <div className='space-y-3'>
      <div className='flex items-start gap-3'>
        <div className='rounded-xl border bg-background p-2 text-muted-foreground'>
          <Wallet className='h-4 w-4' />
        </div>

        <div className='min-w-0 flex-1'>
          <div className='flex flex-wrap items-center gap-2'>
            <div className='text-sm font-medium'>Send XCH</div>
            <ApprovalMetaPill>Wallet</ApprovalMetaPill>
          </div>

          <div className='mt-1 text-xs text-muted-foreground'>
            {appName} wants to send funds from your wallet.
          </div>
        </div>
      </div>

      <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
        <ApprovalDetailRow
          label='Amount'
          value={amount ? `${amount.xch} ${approval.ticker}` : 'Invalid amount'}
        />
        <ApprovalDetailRow label='To' value={summary.address} mono breakAll />
        {handle?.address ? (
          <ApprovalDetailRow
            label={handle.cached ? 'Resolves to (cached)' : 'Resolves to'}
            value={handle.address}
            mono
            breakAll
          />
        ) : null}
        {handle?.address && handle.updatedHeight !== null ? (
          <ApprovalDetailRow
            label='Last updated'
            value={`Height ${handle.updatedHeight.toLocaleString()}`}
          />
        ) : null}
        {summary.clawback != null ? (
          <ApprovalDetailRow
            label='Clawback'
            value={`You can take it back until ${formatTimestamp(summary.clawback)}. The recipient can only claim it after that.`}
          />
        ) : null}
      </div>

      {handle?.error ? (
        <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive'>
          {handle.handle} could not be verified, so this can't be approved.{' '}
          {handle.error}
        </div>
      ) : null}

      {handle?.address && handle.cached ? (
        <div className='rounded-lg border p-2 text-xs text-muted-foreground'>
          {handle.handle} couldn't be verified right now, so the address it was
          verified as recently is shown.
        </div>
      ) : null}

      {handle?.address && handle.previousAddress ? (
        <div className='space-y-2 rounded-lg border border-destructive/40 bg-destructive/10 p-3 text-xs'>
          <div className='font-medium text-destructive'>
            {handle.handle} has changed since you last used it
          </div>
          <div>
            It may have changed hands. Only continue if you trust the new
            address.
          </div>
          <div>
            <div className='text-muted-foreground'>Previous address</div>
            <div className='break-all font-mono'>{handle.previousAddress}</div>
          </div>
          <div>
            <div className='text-muted-foreground'>New address</div>
            <div className='break-all font-mono'>{handle.address}</div>
          </div>
          <label className='flex items-center gap-2'>
            <input
              type='checkbox'
              disabled={working}
              checked={handleChangeAcknowledged}
              onChange={(event) =>
                onHandleChangeAcknowledgedChange(event.target.checked)
              }
            />
            Send to the new address
          </label>
        </div>
      ) : null}

      {memos.length > 0 ? (
        <CallerText
          title={memos.length === 1 ? 'Memo' : `Memos (${memos.length})`}
          label={callerTextLabel}
        >
          <ol className='space-y-2'>
            {memos.map((memo, index) => (
              <Memo key={index} hex={memo} />
            ))}
          </ol>
        </CallerText>
      ) : null}

      <div className='space-y-3 px-1 pt-1'>
        <div>
          <label
            htmlFor='send-xch-fee'
            className='text-xs font-medium text-muted-foreground'
          >
            Network fee
          </label>
          <div className='fee-input-frame mt-1 flex items-center rounded-md border bg-background/50 px-3 transition-colors'>
            <input
              id='send-xch-fee'
              type='text'
              inputMode='decimal'
              autoComplete='off'
              spellCheck={false}
              disabled={working}
              value={feeInput}
              onChange={(event) => onFeeInputChange(event.target.value)}
              aria-invalid={selectedFee === null}
              aria-describedby={
                selectedFee === null ? 'send-xch-fee-description' : undefined
              }
              className='min-w-0 flex-1 bg-transparent py-2 text-sm font-mono outline-hidden disabled:cursor-not-allowed disabled:opacity-60'
            />
            <span className='ml-2 text-xs text-muted-foreground'>
              {approval.ticker}
            </span>
          </div>

          {selectedFee === null ? (
            <div
              id='send-xch-fee-description'
              className='mt-1 text-xs text-destructive'
            >
              Enter a non-negative fee with no more than 12 decimal places.
            </div>
          ) : null}
        </div>

        {hasSuggestedFee && !isUsingSuggestedFee ? (
          <div className='flex justify-center'>
            <button
              type='button'
              disabled={working}
              onClick={() => onFeeInputChange(suggestedFee.xch)}
              className='inline-flex items-center justify-center rounded-md border border-border bg-transparent px-3 py-1.5 text-xs font-medium transition-colors hover:border-primary/50 hover:bg-muted disabled:cursor-not-allowed disabled:opacity-60'
            >
              Use suggested fee {suggestedFee.xch} {approval.ticker}
            </button>
          </div>
        ) : null}

        {hasInvalidSuggestion ? (
          <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive'>
            {appName} suggested an invalid fee. It will not be used.
          </div>
        ) : null}
      </div>
    </div>
  );
}

function Memo({ hex }: { hex: string }) {
  const text = decodeHexText(hex);

  return (
    <li className='space-y-1 rounded-md border px-2 py-2 text-xs'>
      {text !== null ? (
        <div className='whitespace-pre-wrap wrap-anywhere text-sm'>{text}</div>
      ) : null}
      <div className='break-all font-mono text-muted-foreground'>{hex}</div>
    </li>
  );
}
