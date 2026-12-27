import { MessageSquareText } from 'lucide-react';
import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { CallerText } from './CallerText';
import { ApprovalDetailRow, ApprovalMetaPill } from './shared';
import { decodeHexText } from './text';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'signMessage' }>;
  appName: string;
  callerTextLabel?: string;
}

export function SignMessageApprovalCard({
  approval,
  appName,
  callerTextLabel,
}: Props) {
  const decodedMessage = decodeHexText(approval.message);

  return (
    <div className='space-y-3'>
      <div className='flex items-start gap-3'>
        <div className='rounded-xl border bg-background p-2 text-muted-foreground'>
          <MessageSquareText className='h-4 w-4' />
        </div>

        <div className='min-w-0 flex-1'>
          <div className='flex flex-wrap items-center gap-2'>
            <div className='text-sm font-medium'>Sign message</div>
            <ApprovalMetaPill>Wallet</ApprovalMetaPill>
          </div>

          <div className='mt-1 text-xs text-muted-foreground'>
            {appName} wants to sign this message with a key from your active
            wallet.
          </div>
        </div>
      </div>

      <div className='space-y-2 rounded-xl border bg-background/70 p-3'>
        <ApprovalDetailRow
          label='Public key'
          value={approval.publicKey}
          mono
          breakAll
        />
      </div>

      <CallerText title='Message' label={callerTextLabel}>
        <div className='whitespace-pre-wrap break-all font-mono text-xs'>
          {approval.message}
        </div>
      </CallerText>

      {decodedMessage !== null ? (
        <CallerText title='Decoded UTF-8 preview' label={callerTextLabel}>
          <div className='whitespace-pre-wrap wrap-anywhere text-sm'>
            {decodedMessage}
          </div>
        </CallerText>
      ) : null}
    </div>
  );
}
