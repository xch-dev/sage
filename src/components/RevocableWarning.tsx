import { cn } from '@/lib/utils';
import { Trans } from '@lingui/react/macro';
import { UndoDot } from 'lucide-react';
import { ReactNode } from 'react';

export interface TakeBackWarningProps {
  className?: string;
  children: ReactNode;
}

/** Goes with something that others can take back, or take over. */
export function TakeBackWarning({ className, children }: TakeBackWarningProps) {
  return (
    <p
      className={cn(
        'flex items-start gap-1.5 text-sm font-medium text-amber-700 dark:text-amber-400',
        className,
      )}
    >
      <UndoDot className='mt-0.5 h-4 w-4 shrink-0' aria-hidden='true' />
      <span className='min-w-0 break-words'>{children}</span>
    </p>
  );
}

/** Goes with a CAT that has a revocation address, wherever it could be mistaken for one without. */
export function RevocableWarning({ className }: { className?: string }) {
  return (
    <TakeBackWarning className={className}>
      <Trans>The issuer can take this token back at any time.</Trans>
    </TakeBackWarning>
  );
}
