import { useCopied } from '@/hooks/useCopied';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { CopyCheckIcon, CopyIcon } from 'lucide-react';
import { Button, ButtonProps } from './ui/button';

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
  const { copied, copy } = useCopied(value);
  const label = copied ? t`Copied` : (ariaLabel ?? t`Copy ${value}`);

  return (
    <>
      <Button
        type='button'
        size='icon'
        variant='outline'
        onClick={copy}
        className={className}
        aria-label={label}
        title={label}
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
      <CopiedStatus copied={copied} />
    </>
  );
}

/**
 * Announces that something was copied. It's next to the button, since screen readers don't reliably
 * announce that a button's name changed, or what's inside one.
 */
function CopiedStatus({ copied }: { copied: boolean }) {
  return (
    <span className='sr-only' aria-live='polite'>
      {copied ? t`Copied` : ''}
    </span>
  );
}

interface CopyTextButtonProps extends Omit<ButtonProps, 'value' | 'onClick'> {
  value: string;
  copyText?: (text: string) => Promise<void>;
}

/** A `CopyButton` with words on it, which say "Copied" for a moment. */
export function CopyTextButton({
  value,
  copyText,
  children,
  ...props
}: CopyTextButtonProps) {
  const { copied, copy } = useCopied(value, copyText);
  const Icon = copied ? CopyCheckIcon : CopyIcon;

  return (
    <>
      <Button type='button' {...props} onClick={copy}>
        <Icon className='mr-1.5 h-4 w-4' aria-hidden='true' />
        {copied ? <Trans>Copied</Trans> : children}
      </Button>
      <CopiedStatus copied={copied} />
    </>
  );
}
