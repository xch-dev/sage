import { Trans } from '@lingui/react/macro';
import { Clock } from 'lucide-react';

/** Explains that an offer can't be taken because it has expired. */
export function OfferExpiredWarning({ className }: { className?: string }) {
  return (
    <div
      className={`flex items-start gap-2 rounded-md border border-destructive/40 bg-destructive/10 p-3 text-sm text-destructive ${className ?? ''}`}
      role='alert'
    >
      <Clock className='mt-0.5 h-4 w-4 shrink-0' aria-hidden='true' />
      <div className='flex flex-col gap-1'>
        <span className='font-medium'>
          <Trans>This offer has expired</Trans>
        </span>
        <span>
          <Trans>
            It can no longer be taken, since the network would reject it.
          </Trans>
        </span>
      </div>
    </div>
  );
}
