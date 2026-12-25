import { CopyTextButton } from '@/components/CopyButton';
import MnemonicDisplay from '@/components/MnemonicDisplay';
import { ActionBar, Panel } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { LoadingButton } from '@/components/ui/loading-button';
import { Textarea } from '@/components/ui/textarea';
import { copySensitiveText } from '@/lib/clipboard';
import { cleanKey, pickWordsToCheck } from '@/lib/walletKey';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { RefreshCwIcon } from 'lucide-react';
import { PropsWithChildren, ReactNode, useId, useMemo, useState } from 'react';

interface WordsPanelProps {
  ref?: React.Ref<HTMLHeadingElement>;
  title: ReactNode;
  /** What the words are for, and how to keep them. */
  description: ReactNode;
  mnemonic: string;
  onRegenerate: () => void;
}

/** New words for the user to save. */
export function WordsPanel({
  ref,
  title,
  description,
  mnemonic,
  onRegenerate,
  children,
}: PropsWithChildren<WordsPanelProps>) {
  return (
    <Panel
      ref={ref}
      title={title}
      action={
        <div className='flex shrink-0'>
          <Button
            type='button'
            variant='ghost'
            size='icon'
            title={t`Regenerate`}
            aria-label={t`Regenerate`}
            onClick={onRegenerate}
          >
            <RefreshCwIcon className='h-4 w-4' aria-hidden='true' />
          </Button>
          <CopyTextButton
            variant='ghost'
            size='sm'
            className='h-9'
            value={mnemonic}
            copyText={copySensitiveText}
            disabled={!mnemonic}
          >
            <Trans>Copy</Trans>
          </CopyTextButton>
        </div>
      }
    >
      <p className='text-sm text-muted-foreground'>{description}</p>
      <MnemonicDisplay mnemonic={mnemonic} />
      {children}
    </Panel>
  );
}

interface CheckWordsProps {
  headingRef: React.Ref<HTMLHeadingElement>;
  mnemonic: string;
  /** Whether the words are a vault's recovery key, rather than a wallet's seed phrase. */
  isRecoveryKey?: boolean;
  pending?: boolean;
  submitLabel: ReactNode;
  onBack: () => void;
  onDone: () => void;
}

/** Makes sure that the words were saved: all of them, for a password manager, or three of them, for
 *  a copy on paper. */
export function CheckWords({
  headingRef,
  mnemonic,
  isRecoveryKey = false,
  pending = false,
  submitLabel,
  onBack,
  onDone,
}: CheckWordsProps) {
  const id = useId();
  const words = mnemonic.split(' ');
  const wordCount = words.length;
  const positions = useMemo(() => pickWordsToCheck(wordCount), [wordCount]);
  const [byWords, setByWords] = useState(false);
  const [phrase, setPhrase] = useState('');
  const [answers, setAnswers] = useState<Record<number, string>>({});
  const [showMistakes, setShowMistakes] = useState(false);

  const phraseId = `${id}-phrase`;
  const wordId = (position: number) => `${id}-${position}`;
  const answer = (position: number) => cleanKey(answers[position] ?? '');
  const isWrong = (position: number) => answer(position) !== words[position];
  const isPhraseWrong = cleanKey(phrase) !== mnemonic;

  const submit = (event: React.FormEvent) => {
    event.preventDefault();
    const wrongWord = positions.find(isWrong);
    const isRight = byWords ? wrongWord === undefined : !isPhraseWrong;

    if (isRight) {
      onDone();
      return;
    }

    setShowMistakes(true);
    document
      .getElementById(
        wrongWord !== undefined && byWords ? wordId(wrongWord) : phraseId,
      )
      ?.focus();
  };

  return (
    <form onSubmit={submit} className='space-y-4'>
      <Panel
        ref={headingRef}
        title={
          isRecoveryKey ? (
            <Trans>Verify Your Recovery Words</Trans>
          ) : (
            <Trans>Verify Your Seed Phrase</Trans>
          )
        }
      >
        <p className='text-sm text-muted-foreground'>
          {!byWords ? (
            isRecoveryKey ? (
              <Trans>
                Paste them from where you saved them, or type them in.
              </Trans>
            ) : (
              <Trans>Paste it from where you saved it, or type it in.</Trans>
            )
          ) : isRecoveryKey ? (
            <Trans>Enter these three of your recovery words.</Trans>
          ) : (
            <Trans>Enter these three words from your seed phrase.</Trans>
          )}
        </p>
        {byWords ? (
          positions.map((position) => {
            const number = position + 1;

            return (
              <CheckField
                key={position}
                id={wordId(position)}
                label={<Trans>Word {number}</Trans>}
                error={
                  showMistakes &&
                  isWrong(position) && (
                    <Trans>That isn&apos;t word {number}.</Trans>
                  )
                }
              >
                {(field) => (
                  <Input
                    {...field}
                    value={answers[position] ?? ''}
                    onChange={(event) =>
                      setAnswers({ ...answers, [position]: event.target.value })
                    }
                  />
                )}
              </CheckField>
            );
          })
        ) : (
          <CheckField
            id={phraseId}
            label={
              isRecoveryKey ? (
                <Trans>Recovery Words</Trans>
              ) : (
                <Trans>Seed Phrase</Trans>
              )
            }
            error={
              showMistakes &&
              isPhraseWrong &&
              (isRecoveryKey ? (
                <Trans>Those don&apos;t match your recovery words.</Trans>
              ) : (
                <Trans>That doesn&apos;t match your seed phrase.</Trans>
              ))
            }
          >
            {(field) => (
              <Textarea
                {...field}
                className='min-h-24'
                value={phrase}
                onChange={(event) => setPhrase(event.target.value)}
              />
            )}
          </CheckField>
        )}
        <Button
          type='button'
          variant='link'
          className='h-auto p-0'
          onClick={() => {
            setByWords(!byWords);
            setShowMistakes(false);
          }}
        >
          {!byWords ? (
            <Trans>Enter Three Words Instead</Trans>
          ) : isRecoveryKey ? (
            <Trans>Paste All Words Instead</Trans>
          ) : (
            <Trans>Paste Seed Phrase Instead</Trans>
          )}
        </Button>
      </Panel>
      <ActionBar>
        <Button
          type='button'
          variant='outline'
          disabled={pending}
          onClick={onBack}
        >
          <Trans>Back</Trans>
        </Button>
        <LoadingButton
          type='submit'
          loading={pending}
          loadingText={t`Creating`}
          disabled={byWords ? !positions.every(answer) : !cleanKey(phrase)}
        >
          {submitLabel}
        </LoadingButton>
      </ActionBar>
    </form>
  );
}

/** A labelled field for secret words, which nothing may suggest, correct or remember. */
function CheckField({
  id,
  label,
  error,
  children,
}: {
  id: string;
  label: ReactNode;
  error: ReactNode;
  children: (field: {
    id: string;
    autoComplete: string;
    autoCapitalize: string;
    autoCorrect: string;
    spellCheck: boolean;
    'aria-invalid': boolean;
    'aria-describedby': string | undefined;
  }) => ReactNode;
}) {
  const errorId = `${id}-error`;

  return (
    <div className='space-y-1.5'>
      <Label htmlFor={id}>{label}</Label>
      {children({
        id,
        autoComplete: 'off',
        autoCapitalize: 'none',
        autoCorrect: 'off',
        spellCheck: false,
        'aria-invalid': !!error,
        'aria-describedby': error ? errorId : undefined,
      })}
      {error && (
        <p
          id={errorId}
          role='alert'
          className='tone-danger rounded-md border px-2 py-1 text-sm'
        >
          {error}
        </p>
      )}
    </div>
  );
}
