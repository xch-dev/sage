import { Label } from '@/components/ui/label';
import { Textarea } from '@/components/ui/textarea';
import { recognizeKey } from '@/lib/walletKey';
import { plural, t } from '@lingui/core/macro';
import { ReactNode, useId } from 'react';

/** A field for the words of a key, which is never remembered by the system. */
export function WordsField({
  label,
  value,
  onChange,
  error = null,
}: {
  label: ReactNode;
  value: string;
  onChange: (words: string) => void;
  /** Why the words can't be used. */
  error?: string | null;
}) {
  const id = useId();
  const status = describe(value);

  return (
    <div className='space-y-1.5'>
      <Label htmlFor={id}>{label}</Label>
      <Textarea
        id={id}
        className='h-24 resize-none'
        autoComplete='off'
        autoCapitalize='none'
        autoCorrect='off'
        spellCheck={false}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        aria-invalid={error !== null}
        aria-describedby={`${id}-status`}
      />
      <div id={`${id}-status`} aria-live='polite' className='text-sm'>
        {error ? (
          <p className='tone-danger rounded-md border px-3 py-2'>{error}</p>
        ) : (
          <p className='text-muted-foreground'>{status}</p>
        )}
      </div>
    </div>
  );
}

function describe(value: string): string {
  const key = recognizeKey(value);

  switch (key?.type) {
    case 'seed_phrase':
    case 'private_key':
      return '';
    case 'words':
      return plural(key.count, {
        one: '# word so far. A key usually has 24.',
        other: '# words so far. A key usually has 24.',
      });
    case undefined:
      return t`Separate the words with spaces.`;
    default:
      return t`This doesn't look like the words of a key.`;
  }
}
