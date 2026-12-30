import Header from '@/components/Header';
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
import {
  WalletNameField,
  WalletNameValues,
} from '@/components/WalletNameField';
import { CheckWords, WordsPanel } from '@/components/WordsBackup';
import { useAddWallet } from '@/hooks/useAddWallet';
import { useNewWords } from '@/hooks/useNewWords';
import { useStepFocus } from '@/hooks/useStepFocus';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useState } from 'react';
import { useForm } from 'react-hook-form';
import { useNavigate } from 'react-router-dom';
import { commands } from '../bindings';
import Container from '../components/Container';

const NAME_STEP = 0;
const WORDS_STEP = 1;
const CHECK_STEP = 2;

export default function CreateWallet() {
  const navigate = useNavigate();
  const { addWallet, pending } = useAddWallet();

  const [step, setStep] = useState(NAME_STEP);
  const [use24Words, setUse24Words] = useState(true);
  const [saveMnemonic, setSaveMnemonic] = useState(true);
  const { mnemonic, regenerate } = useNewWords(use24Words);
  const [verifiedPhrase, setVerifiedPhrase] = useState<string | null>(null);
  const headingRef = useStepFocus(step);

  const form = useForm<WalletNameValues>({
    defaultValues: { name: '', emoji: null },
  });

  const create = (phrase: string) => {
    const { name, emoji } = form.getValues();

    addWallet(
      commands.importWallet({
        name,
        key: phrase,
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
          <Steps current={step} names={[t`Name`, t`Back Up`, t`Verify`]} />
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
                title={<Trans>Back Up Your Seed Phrase</Trans>}
                description={
                  <Trans>
                    It&apos;s the only way to get this wallet back if you lose
                    this device. Anyone who sees it can spend your funds.
                  </Trans>
                }
                mnemonic={mnemonic}
                onRegenerate={regenerate}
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
                  onChange={setUse24Words}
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
            <CheckWords
              headingRef={headingRef}
              mnemonic={mnemonic}
              pending={pending}
              submitLabel={<Trans>Create Wallet</Trans>}
              onBack={() => setStep(WORDS_STEP)}
              onDone={() =>
                saveMnemonic ? create(mnemonic) : setVerifiedPhrase(mnemonic)
              }
            />
          )}
        </Column>
      </Container>

      <Dialog
        open={verifiedPhrase !== null}
        onOpenChange={(open) => {
          if (!open) setVerifiedPhrase(null);
        }}
      >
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
            <Button variant='outline' onClick={() => setVerifiedPhrase(null)}>
              <Trans>Cancel</Trans>
            </Button>
            <Button
              onClick={() => {
                setVerifiedPhrase(null);
                if (verifiedPhrase) create(verifiedPhrase);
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
