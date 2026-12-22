import { useCopied } from '@/hooks/useCopied';
import { t } from '@lingui/core/macro';
import { CopyCheckIcon, CopyIcon } from 'lucide-react';
import { Button } from './ui/button';

interface CopyButtonProps {
  value: string;
  className?: string;
  onCopy?: () => void;
  'aria-label'?: string;
}

export function CopyButton({
  value,
  className,
  onCopy,
  'aria-label': ariaLabel,
}: CopyButtonProps) {
  const { copied, copy } = useCopied();

  return (
    <Button
      size='icon'
      variant='outline'
      onClick={async () => {
        if (await copy(value)) onCopy?.();
      }}
      className={className}
      aria-label={ariaLabel || (copied ? t`Copied!` : t`Copy ${value}`)}
      title={copied ? t`Copied!` : t`Copy ${value}`}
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
