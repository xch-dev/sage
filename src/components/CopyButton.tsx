import { useCopied } from '@/hooks/useCopied';
import { t } from '@lingui/core/macro';
import { CopyCheckIcon, CopyIcon } from 'lucide-react';
import { Button } from './ui/button';

interface CopyButtonProps {
  value: string;
  className?: string;
  'aria-label'?: string;
}

/** Copies a value, then shows a check mark for a moment, so it doesn't need a toast too. */
export function CopyButton({
  value,
  className,
  'aria-label': ariaLabel,
}: CopyButtonProps) {
  const { copied, copy } = useCopied();

  return (
    <Button
      size='icon'
      variant='outline'
      onClick={() => copy(value)}
      className={className}
      aria-label={copied ? t`Copied` : (ariaLabel ?? t`Copy ${value}`)}
      title={copied ? t`Copied` : t`Copy ${value}`}
    >
      {copied ? (
        <CopyCheckIcon
          className='h-4 w-4 text-emerald-500'
          aria-hidden='true'
        />
      ) : (
        <CopyIcon
          className='h-4 w-4 text-muted-foreground'
          aria-hidden='true'
        />
      )}
    </Button>
  );
}
