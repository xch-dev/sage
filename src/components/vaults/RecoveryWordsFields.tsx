import { WordsField } from '@/components/vaults/WordsField';
import { Trans } from '@lingui/react/macro';

/** A field for each recovery key that has to be entered, which is usually just one. */
export function RecoveryWordsFields({
  words,
  onChange,
  error,
}: {
  words: string[];
  onChange: (words: string[]) => void;
  error?: string | null;
}) {
  return words.map((value, index) => {
    const number = index + 1;
    return (
      <WordsField
        // eslint-disable-next-line react/no-array-index-key
        key={index}
        label={
          words.length > 1 ? (
            <Trans>Words of Recovery Key {number}</Trans>
          ) : (
            <Trans>Your 24 Recovery Words</Trans>
          )
        }
        value={value}
        onChange={(value) =>
          onChange(words.map((old, i) => (i === index ? value : old)))
        }
        // It isn't known which of them it's about.
        error={number === words.length ? error : null}
      />
    );
  });
}
