import Header from '@/components/Header';
import MnemonicDisplay from '@/components/MnemonicDisplay';
import {
  ActionBar,
  Column,
  Disclosure,
  Panel,
  Steps,
  SwitchRow,
} from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Form } from '@/components/ui/form';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { LoadingButton } from '@/components/ui/loading-button';
import { Textarea } from '@/components/ui/textarea';
import {
  WalletNameField,
  WalletNameValues,
} from '@/components/WalletNameField';
import { useAddWallet } from '@/hooks/useAddWallet';
import { useCopied } from '@/hooks/useCopied';
import { useErrors } from '@/hooks/useErrors';
import { copySensitiveText } from '@/lib/clipboard';
import { cleanKey, pickWordsToCheck } from '@/lib/walletKey';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { CopyCheckIcon, CopyIcon, RefreshCwIcon } from 'lucide-react';
import {
  useCallback,
  useEffect,
  useMemo,
  useId,
  useRef,
  useState,
} from 'react';
import { useForm } from 'react-hook-form';
import { useNavigate } from 'react-router-dom';
import { commands } from '../bindings';
import Container from '../components/Container';

const NAME_STEP = 0;
const WORDS_STEP = 1;
const CHECK_STEP = 2;

export default function CreateWallet() {
  const { addError } = useErrors();
  const navigate = useNavigate();
  const { addWallet, pending } = useAddWallet();

  const [step, setStep] = useState(NAME_STEP);
  const [use24Words, setUse24Words] = useState(true);
  const [saveMnemonic, setSaveMnemonic] = useState(true);
  const [mnemonic, setMnemonic] = useState('');
  const [isConfirmOpen, setIsConfirmOpen] = useState(false);

  const form = useForm<WalletNameValues>({
    defaultValues: { name: '', emoji: null },
  });

  const mnemonicRequestId = useRef(0);

  const loadMnemonic = useCallback(() => {
    const requestId = ++mnemonicRequestId.current;

    commands
      .generateMnemonic({ use_24_words: use24Words })
      .then((data) => {
        if (requestId !== mnemonicRequestId.current) return;

        setMnemonic(data.mnemonic);
      })
      .catch((error) => {
        if (requestId === mnemonicRequestId.current) {
          addError(error);
        }
      });
  }, [use24Words, addError]);

  useEffect(() => {
    loadMnemonic();
  }, [loadMnemonic]);

  // Moves keyboard and screen reader users to the start of each new step.
  const headingRef = useRef<HTMLHeadingElement>(null);
  const shownStep = useRef(step);
  useEffect(() => {
    if (shownStep.current === step) return;
    shownStep.current = step;
    headingRef.current?.focus();
  }, [step]);

  const create = () => {
    const { name, emoji } = form.getValues();

    addWallet(
      commands.importWallet({
        name,
        key: mnemonic,
        // The initial sync status needs a receive address before background sync starts.
        derivation_index: 1,
        save_secrets: saveMnemonic,
        emoji: emoji || null,
      }),
    );
  };

  return (
    <SafeAreaView>
      <Header
        title={<Trans>Create Wallet</Trans>}
        back={() => (step === NAME_STEP ? navigate('/add') : setStep(step - 1))}
      />
      <Container>
        <Column>
          <Steps current={step} names={[t`Name`, t`Back up`, t`Verify`]} />
          {step === NAME_STEP && (
            <Form {...form}>
              <form
                onSubmit={form.handleSubmit(() => setStep(WORDS_STEP))}
                className='space-y-4'
              >
                <Panel ref={headingRef} title={<Trans>Name Your Wallet</Trans>}>
                  <p className='text-sm text-muted-foreground'>
                    <Trans>
                      Only you see this. You can change it at any time.
                    </Trans>
                  </p>
                  <WalletNameField />
                </Panel>
                <ActionBar>
                  <Button type='submit' disabled={!form.watch('name').trim()}>
                    <Trans>Continue</Trans>
                  </Button>
                </ActionBar>
              </form>
            </Form>
          )}
          {step === WORDS_STEP && (
            <>
              <WordsPanel
                ref={headingRef}
                mnemonic={mnemonic}
                onRegenerate={loadMnemonic}
              />
              <Disclosure label={<Trans>Advanced</Trans>}>
                <SwitchRow
                  label={<Trans>Use 24 Words</Trans>}
                  description={
                    <Trans>
                      12 words are already hard enough to guess. 24 add a
                      further margin.
                    </Trans>
                  }
                  checked={use24Words}
                  onChange={(checked) => {
                    // The old words must not be written down for the new length.
                    setMnemonic('');
                    setUse24Words(checked);
                  }}
                />
                <SwitchRow
                  label={<Trans>Save Seed Phrase</Trans>}
                  description={
                    <Trans>
                      Turn this off to make a cold wallet. It can&apos;t sign
                      transactions, and Sage can&apos;t show you the seed phrase
                      again.
                    </Trans>
                  }
                  checked={saveMnemonic}
                  onChange={setSaveMnemonic}
                />
              </Disclosure>
              <ActionBar>
                <Button variant='outline' onClick={() => setStep(NAME_STEP)}>
                  <Trans>Back</Trans>
                </Button>
                <Button
                  disabled={!mnemonic}
                  onClick={() => setStep(CHECK_STEP)}
                >
                  <Trans>Continue</Trans>
                </Button>
              </ActionBar>
            </>
          )}
          {step === CHECK_STEP && (
            <CheckBackup
              headingRef={headingRef}
              mnemonic={mnemonic}
              pending={pending}
              onBack={() => setStep(WORDS_STEP)}
              onDone={() => (saveMnemonic ? create() : setIsConfirmOpen(true))}
            />
          )}
        </Column>
      </Container>

      <Dialog open={isConfirmOpen} onOpenChange={setIsConfirmOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              <Trans>Create a cold wallet?</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>
                Sage won&apos;t save this seed phrase, so make sure you have a
                backup. You won&apos;t be able to see it here later, and this
                wallet won&apos;t be able to make transactions.
              </Trans>
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant='outline' onClick={() => setIsConfirmOpen(false)}>
              <Trans>Cancel</Trans>
            </Button>
            <Button
              onClick={() => {
                setIsConfirmOpen(false);
                create();
              }}
            >
              <Trans>Create Wallet</Trans>
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </SafeAreaView>
  );
}

function WordsPanel({
  ref,
  mnemonic,
  onRegenerate,
}: {
  ref: React.Ref<HTMLHeadingElement>;
  mnemonic: string;
  onRegenerate: () => void;
}) {
  return (
    <Panel
      ref={ref}
      title={<Trans>Back Up Your Seed Phrase</Trans>}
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
          {/* Different words haven't been copied yet. */}
          <CopyWordsButton key={mnemonic} mnemonic={mnemonic} />
        </div>
      }
    >
      <p className='text-sm text-muted-foreground'>
        <Trans>
          It&apos;s the only way to get this wallet back if you lose this
          device. Anyone who sees it can spend your funds.
        </Trans>
      </p>
      <MnemonicDisplay mnemonic={mnemonic} />
    </Panel>
  );
}

/** Makes sure that the seed phrase was saved: all of it, for a password manager, or three words of
 *  it, for a copy on paper. */
function CheckBackup({
  headingRef,
  mnemonic,
  pending,
  onBack,
  onDone,
}: {
  headingRef: React.Ref<HTMLHeadingElement>;
  mnemonic: string;
  pending: boolean;
  onBack: () => void;
  onDone: () => void;
}) {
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

    if (byWords ? wrongWord === undefined : !isPhraseWrong) {
      onDone();
      return;
    }

    setShowMistakes(true);
    document
      .getElementById(
        byWords && wrongWord !== undefined ? wordId(wrongWord) : phraseId,
      )
      ?.focus();
  };

  return (
    <form onSubmit={submit} className='space-y-4'>
      <Panel ref={headingRef} title={<Trans>Verify Your Seed Phrase</Trans>}>
        <p className='text-sm text-muted-foreground'>
          {byWords ? (
            <Trans>Enter these three words from your seed phrase.</Trans>
          ) : (
            <Trans>Paste it from where you saved it, or type it in.</Trans>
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
            label={<Trans>Seed Phrase</Trans>}
            error={
              showMistakes &&
              isPhraseWrong && (
                <Trans>That doesn&apos;t match your seed phrase.</Trans>
              )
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
          {byWords ? (
            <Trans>Paste Seed Phrase Instead</Trans>
          ) : (
            <Trans>Enter Three Words Instead</Trans>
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
          <Trans>Create Wallet</Trans>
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
  label: React.ReactNode;
  error: React.ReactNode;
  children: (field: {
    id: string;
    autoComplete: string;
    autoCapitalize: string;
    autoCorrect: string;
    spellCheck: boolean;
    'aria-invalid': boolean;
    'aria-describedby': string | undefined;
  }) => React.ReactNode;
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

function CopyWordsButton({ mnemonic }: { mnemonic: string }) {
  const { copied, copy } = useCopied(copySensitiveText);

  return (
    <Button
      type='button'
      variant='ghost'
      size='sm'
      className='h-9'
      onClick={() => copy(mnemonic)}
      disabled={!mnemonic}
    >
      {copied ? (
        <CopyCheckIcon className='mr-1.5 h-4 w-4' aria-hidden='true' />
      ) : (
        <CopyIcon className='mr-1.5 h-4 w-4' aria-hidden='true' />
      )}
      <span aria-live='polite'>
        {copied ? <Trans>Copied</Trans> : <Trans>Copy</Trans>}
      </span>
    </Button>
  );
}
