import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { DEFAULT_RECOVERY_WAIT_HOURS, HOUR, parseWait } from '@/lib/vaults';
import { Trans } from '@lingui/react/macro';
import { useId } from 'react';

/** How long a recovery takes, in hours. */
export function RecoveryWaitField({
  value,
  onChange,
}: {
  value: string;
  onChange: (hours: string) => void;
}) {
  const id = useId();
  const wait = parseWait(value);
  const isShort = wait !== null && wait < DEFAULT_RECOVERY_WAIT_HOURS * HOUR;

  return (
    <div className='space-y-1.5'>
      <Label htmlFor={id}>
        <Trans>Recovery wait</Trans>
      </Label>
      <div className='flex items-center gap-2'>
        <Input
          id={id}
          inputMode='decimal'
          className='w-24'
          value={value}
          onChange={(event) => onChange(event.target.value)}
          aria-invalid={wait === null}
          aria-describedby={`${id}-description`}
        />
        <span className='text-sm'>
          <Trans>hours</Trans>
        </span>
      </div>
      <p id={`${id}-description`} className='text-sm text-muted-foreground'>
        <Trans>
          How long you have to stop a recovery that you didn&apos;t start.
        </Trans>
      </p>
      {wait === null ? (
        <p
          role='alert'
          className='tone-danger rounded-md border px-3 py-2 text-sm'
        >
          <Trans>The recovery wait has to be between an hour and a year.</Trans>
        </p>
      ) : (
        isShort && (
          <p
            role='alert'
            className='tone-warning rounded-md border px-3 py-2 text-sm'
          >
            <Trans>
              Under {DEFAULT_RECOVERY_WAIT_HOURS} hours isn&apos;t recommended.
              You could miss a recovery that somebody else starts while you
              sleep.
            </Trans>
          </p>
        )
      )}
    </div>
  );
}
