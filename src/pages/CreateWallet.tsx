import Header from '@/components/Header';
import MnemonicDisplay from '@/components/MnemonicDisplay';
import {
  ActionBar,
  Column,
  Disclosure,
  Panel,
  Steps,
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
import { Switch } from '@/components/ui/switch';
import {
  WalletNameField,
  WalletNameValues,
} from '@/components/WalletNameField';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { copySensitiveText } from '@/lib/clipboard';
import { toCustomError } from '@/lib/errors';
import { pickWordsToCheck } from '@/lib/walletKey';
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
import { fetchState } from '../state';

const NAME_STEP = 0;
const WORDS_STEP = 1;
const CHECK_STEP = 2;

export default function CreateWallet() {
  const { addError } = useErrors();
  const navigate = useNavigate();
  const { setWallet } = useWallet();

  const [step, setStep] = useState(NAME_STEP);
  const [use24Words, setUse24Words] = useState(true);
  const [saveMnemonic, setSaveMnemonic] = useState(true);
  const [mnemonic, setMnemonic] = useState('');
  const [isConfirmOpen, setIsConfirmOpen] = useState(false);
  const [pending, setPending] = useState(false);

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
    setPending(true);

    commands
      .importWallet({
        name,
        key: mnemonic,
        // The initial sync status needs a receive address before background sync starts.
        derivation_index: 1,
        save_secrets: saveMnemonic,
        emoji: emoji || null,
      })
      .then(async () => {
        await fetchState();
        const data = await commands.getWallet({});
        setWallet(data.wallet);
        navigate('/wallet');
      })
      .catch((error) => addError(toCustomError(error)))
      .finally(() => setPending(false));
  };

  return (
    <SafeAreaView>
      <Header
        title={<Trans>Create a wallet</Trans>}
        back={() => (step === NAME_STEP ? navigate('/add') : setStep(step - 1))}
      />
      <Container>
        <Column>
          <Steps
            current={step}
            names={[t`Name`, t`Back up your words`, t`Check`]}
          />
          {step === NAME_STEP && (
            <Form {...form}>
              <form
                onSubmit={form.handleSubmit(() => setStep(WORDS_STEP))}
                className='space-y-4'
              >
                <Panel ref={headingRef} title={<Trans>Name your wallet</Trans>}>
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
                wordCount={use24Words ? 24 : 12}
                onRegenerate={loadMnemonic}
              />
              <Disclosure
                label={
                  <Trans>
                    Advanced: 12 words, don&apos;t keep the words in Sage
                  </Trans>
                }
              >
                <SwitchRow
                  label={<Trans>Use 24 words</Trans>}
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
                  label={<Trans>Keep the words in Sage</Trans>}
                  description={
                    <Trans>
                      Turn this off to make a cold wallet. It can&apos;t sign
                      transactions, and Sage can&apos;t show you the words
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
                  <Trans>I wrote them down</Trans>
                </Button>
              </ActionBar>
            </>
          )}
          {step === CHECK_STEP && (
            <CheckWords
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
                Sage won&apos;t keep these words, so make sure your written copy
                is safe. You won&apos;t be able to see them here later, and this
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
              <Trans>Create wallet</Trans>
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
  wordCount,
  onRegenerate,
}: {
  ref: React.Ref<HTMLHeadingElement>;
  mnemonic: string;
  wordCount: number;
  onRegenerate: () => void;
}) {
  const { addError } = useErrors();
  const [copiedMnemonic, setCopiedMnemonic] = useState('');
  const isCopied = mnemonic !== '' && copiedMnemonic === mnemonic;

  const copy = () => {
    copySensitiveText(mnemonic)
      .then(() => setCopiedMnemonic(mnemonic))
      .catch(addError);
  };

  return (
    <Panel
      ref={ref}
      title={<Trans>Write these {wordCount} words down</Trans>}
      action={
        <div className='flex shrink-0'>
          <Button
            type='button'
            variant='ghost'
            size='icon'
            title={t`Get different words`}
            aria-label={t`Get different words`}
            onClick={onRegenerate}
          >
            <RefreshCwIcon className='h-4 w-4' aria-hidden='true' />
          </Button>
          <Button
            type='button'
            variant='ghost'
            size='sm'
            className='h-9'
            onClick={copy}
            disabled={!mnemonic}
          >
            {isCopied ? (
              <CopyCheckIcon className='mr-1.5 h-4 w-4' aria-hidden='true' />
            ) : (
              <CopyIcon className='mr-1.5 h-4 w-4' aria-hidden='true' />
            )}
            {isCopied ? <Trans>Copied</Trans> : <Trans>Copy</Trans>}
          </Button>
        </div>
      }
    >
      <p className='text-sm text-muted-foreground'>
        <Trans>
          They&apos;re the only way to get this wallet back if you lose this
          device. Anyone who sees them can spend your funds.
        </Trans>
      </p>
      <MnemonicDisplay mnemonic={mnemonic} />
    </Panel>
  );
}

function SwitchRow({
  label,
  description,
  checked,
  onChange,
}: {
  label: React.ReactNode;
  description: React.ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  const id = useId();

  return (
    <div className='flex items-center justify-between gap-4'>
      <div className='space-y-1'>
        <Label htmlFor={id}>{label}</Label>
        <p id={`${id}-description`} className='text-sm text-muted-foreground'>
          {description}
        </p>
      </div>
      <Switch
        id={id}
        aria-describedby={`${id}-description`}
        checked={checked}
        onCheckedChange={onChange}
      />
    </div>
  );
}

function CheckWords({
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
  const [answers, setAnswers] = useState<Record<number, string>>({});
  const [showMistakes, setShowMistakes] = useState(false);

  const answer = (position: number) =>
    (answers[position] ?? '').trim().toLowerCase();
  const isWrong = (position: number) => answer(position) !== words[position];

  const submit = (event: React.FormEvent) => {
    event.preventDefault();
    const mistake = positions.find(isWrong);

    if (mistake === undefined) {
      onDone();
    } else {
      setShowMistakes(true);
      document.getElementById(`${id}-${mistake}`)?.focus();
    }
  };

  return (
    <form onSubmit={submit} className='space-y-4'>
      <Panel ref={headingRef} title={<Trans>Check your written copy</Trans>}>
        <p className='text-sm text-muted-foreground'>
          <Trans>Type these three words from the copy you just made.</Trans>
        </p>
        {positions.map((position) => {
          const inputId = `${id}-${position}`;
          const number = position + 1;
          const showMistake = showMistakes && isWrong(position);

          return (
            <div key={position} className='space-y-1.5'>
              <Label htmlFor={inputId}>
                <Trans>Word {number}</Trans>
              </Label>
              <Input
                id={inputId}
                value={answers[position] ?? ''}
                onChange={(event) =>
                  setAnswers({ ...answers, [position]: event.target.value })
                }
                autoComplete='off'
                autoCapitalize='none'
                autoCorrect='off'
                spellCheck={false}
                aria-invalid={showMistake}
                aria-describedby={showMistake ? `${inputId}-error` : undefined}
              />
              {showMistake && (
                <p
                  id={`${inputId}-error`}
                  role='alert'
                  className='tone-danger rounded-md border px-2 py-1 text-sm'
                >
                  <Trans>
                    That isn&apos;t word {number}. Check your written copy.
                  </Trans>
                </p>
              )}
            </div>
          );
        })}
      </Panel>
      <ActionBar>
        <Button
          type='button'
          variant='outline'
          disabled={pending}
          onClick={onBack}
        >
          <Trans>See the words again</Trans>
        </Button>
        <LoadingButton
          type='submit'
          loading={pending}
          loadingText={t`Creating`}
          disabled={!positions.every(answer)}
        >
          <Trans>Create wallet</Trans>
        </LoadingButton>
      </ActionBar>
    </form>
  );
}
