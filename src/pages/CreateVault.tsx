import { commands, CreateVault as CreateVaultRequest } from '@/bindings';
import Container from '@/components/Container';
import Header from '@/components/Header';
import {
  ActionBar,
  Column,
  DetailLine,
  Disclosure,
  InfoRow,
  Panel,
  Steps,
} from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Form } from '@/components/ui/form';
import { LoadingButton } from '@/components/ui/loading-button';
import {
  EverydayKeysField,
  NEW_EVERYDAY_KEY,
} from '@/components/vaults/EverydayKeysField';
import { RecoveryWaitField } from '@/components/vaults/RecoveryWaitField';
import { RecoveryWordsPanel } from '@/components/vaults/RecoveryWordsPanel';
import { UnitAmount, VaultCostPanel } from '@/components/vaults/VaultCostPanel';
import {
  WalletNameField,
  WalletNameValues,
} from '@/components/WalletNameField';
import { CheckWords } from '@/components/WordsBackup';
import { useAddWallet } from '@/hooks/useAddWallet';
import { useBiometric } from '@/hooks/useBiometric';
import { useDefaultFee } from '@/hooks/useDefaultFee';
import { useNewWords } from '@/hooks/useNewWords';
import { useStepFocus } from '@/hooks/useStepFocus';
import { useVaultCost } from '@/hooks/useVaultCost';
import { useVaultPayers } from '@/hooks/useVaultPayers';
import { FeeParams } from '@/lib/fees';
import {
  DEFAULT_RECOVERY_WAIT_HOURS,
  formatWait,
  parseWait,
} from '@/lib/vaults';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Info, KeyRound, LifeBuoy } from 'lucide-react';
import { useState } from 'react';
import { useForm } from 'react-hook-form';
import { useNavigate } from 'react-router-dom';

const NAME_STEP = 0;
const WORDS_STEP = 1;
const CHECK_STEP = 2;
const REVIEW_STEP = 3;

/** Creates a vault, which another wallet pays for. */
export default function CreateVault() {
  const navigate = useNavigate();
  const { addWallet, pending } = useAddWallet();
  const { promptIfEnabled } = useBiometric();
  const payers = useVaultPayers();
  const { fee: defaultFee } = useDefaultFee();

  const [step, setStep] = useState(NAME_STEP);
  const [everyday, setEveryday] = useState(NEW_EVERYDAY_KEY);
  const [waitHours, setWaitHours] = useState(
    DEFAULT_RECOVERY_WAIT_HOURS.toString(),
  );
  const [saveWords, setSaveWords] = useState(true);
  const [payer, setPayer] = useState<number | null>(null);
  const [fee, setFee] = useState(defaultFee);
  const { mnemonic, regenerate } = useNewWords(true);
  const headingRef = useStepFocus(step);

  const form = useForm<WalletNameValues>({
    defaultValues: { name: '', emoji: null },
  });

  const { name, emoji } = form.watch();
  const wait = parseWait(waitHours);
  const waitText = formatWait(wait ?? 0);

  const request = (
    fee: FeeParams,
    auto_submit: boolean,
  ): CreateVaultRequest => ({
    name: name.trim(),
    everyday_keys: everyday.keys,
    everyday_threshold: everyday.threshold,
    recovery_keys: [mnemonic],
    recovery_threshold: 1,
    save_recovery_keys: saveWords,
    recovery_wait: wait ?? undefined,
    payer,
    emoji: emoji || null,
    ...fee,
    auto_submit,
  });

  const cost = useVaultCost(
    fee,
    step === REVIEW_STEP ? String(payer) : null,
    (fee) => commands.createVault(request(fee, false)),
  );

  const create = async () => {
    if (!cost.cost || !(await promptIfEnabled())) return;
    // Exactly what was shown is paid, or nothing happens.
    const fee = { fee: cost.cost.fee.toString(), fee_per_cost: null };
    addWallet(commands.createVault(request(fee, true)), '/vault/new');
  };

  if (payers?.length === 0) {
    return (
      <Page onBack={() => navigate('/add')}>
        <Alert>
          <Info className='h-4 w-4' />
          <AlertTitle>
            <Trans>You need another wallet first</Trans>
          </AlertTitle>
          <AlertDescription>
            <p>
              <Trans>
                A vault is created on the blockchain, so a seed phrase wallet
                with a little XCH has to pay for it.
              </Trans>
            </p>
            <Button className='mt-3' onClick={() => navigate('/create')}>
              <Trans>Create a wallet</Trans>
            </Button>
          </AlertDescription>
        </Alert>
      </Page>
    );
  }

  return (
    <Page
      onBack={() =>
        step === NAME_STEP
          ? navigate('/add')
          : setStep(step === REVIEW_STEP ? WORDS_STEP : step - 1)
      }
    >
      <Steps
        current={step}
        names={[t`Name`, t`Recovery key`, t`Check`, t`Review`]}
      />
      {step === NAME_STEP && (
        <Form {...form}>
          <form
            onSubmit={form.handleSubmit(() => setStep(WORDS_STEP))}
            className='space-y-4'
          >
            <Panel ref={headingRef} title={<Trans>Name your vault</Trans>}>
              <WalletNameField />
            </Panel>
            <Panel title={<Trans>Your vault has two keys</Trans>}>
              <InfoRow
                icon={KeyRound}
                title={<Trans>Everyday key</Trans>}
                description={
                  <Trans>
                    Approves everything you send. Sage makes a new one and keeps
                    it on this device.
                  </Trans>
                }
              />
              <InfoRow
                icon={LifeBuoy}
                title={<Trans>Recovery key</Trans>}
                description={
                  <Trans>
                    Gets you back in if you lose the everyday key. It&apos;s 24
                    words, and you&apos;ll write them down next.
                  </Trans>
                }
              />
              {wait !== null && (
                <p className='text-sm text-muted-foreground'>
                  <Trans>
                    Recovering takes {waitText}. Your address stays the same.
                  </Trans>
                </p>
              )}
            </Panel>
            <Disclosure
              label={
                <Trans>
                  Advanced: existing keys, several keys, recovery wait
                </Trans>
              }
            >
              <EverydayKeysField
                value={everyday}
                onChange={setEveryday}
                wallets={payers ?? []}
              />
              <RecoveryWaitField value={waitHours} onChange={setWaitHours} />
            </Disclosure>
            <ActionBar>
              <Button type='submit' disabled={!name.trim() || wait === null}>
                <Trans>Continue</Trans>
              </Button>
            </ActionBar>
          </form>
        </Form>
      )}
      {step === WORDS_STEP && (
        <>
          <RecoveryWordsPanel
            ref={headingRef}
            mnemonic={mnemonic}
            onRegenerate={regenerate}
            isSaved={saveWords}
            onSavedChange={setSaveWords}
          />
          <ActionBar>
            <Button variant='outline' onClick={() => setStep(NAME_STEP)}>
              <Trans>Back</Trans>
            </Button>
            <Button disabled={!mnemonic} onClick={() => setStep(CHECK_STEP)}>
              <Trans>I wrote them down</Trans>
            </Button>
          </ActionBar>
        </>
      )}
      {step === CHECK_STEP && (
        <CheckWords
          headingRef={headingRef}
          mnemonic={mnemonic}
          submitLabel={<Trans>Continue</Trans>}
          onBack={() => setStep(WORDS_STEP)}
          onDone={() => setStep(REVIEW_STEP)}
        />
      )}
      {step === REVIEW_STEP && (
        <>
          <Panel
            ref={headingRef}
            title={
              <>
                {emoji} {name}
              </>
            }
          >
            <DetailLine label={<Trans>Everyday key</Trans>}>
              <EverydaySummary
                count={everyday.keys.length}
                threshold={everyday.threshold}
                isNew={everyday.keys.every((key) => key.kind === 'new')}
              />
            </DetailLine>
            <DetailLine label={<Trans>Recovery key</Trans>}>
              {saveWords ? (
                <Trans>24 words, written down and in Sage</Trans>
              ) : (
                <Trans>24 words, written down</Trans>
              )}
            </DetailLine>
            <DetailLine label={<Trans>Recovery wait</Trans>}>
              {waitText}
            </DetailLine>
          </Panel>
          <VaultCostPanel
            fee={fee}
            onFeeChange={setFee}
            cost={cost}
            payers={payers ?? []}
            payer={payer}
            onPayerChange={setPayer}
            note={
              <Trans>
                A vault is created on the blockchain, so another wallet pays for
                it. Anyone can see that this wallet paid.
              </Trans>
            }
          >
            {cost.cost && (
              <DetailLine label={<Trans>Vault coin</Trans>}>
                <UnitAmount amount={cost.cost.amount} />
              </DetailLine>
            )}
          </VaultCostPanel>
          <ActionBar>
            <Button
              variant='outline'
              disabled={pending}
              onClick={() => setStep(WORDS_STEP)}
            >
              <Trans>Back</Trans>
            </Button>
            <LoadingButton
              loading={pending}
              loadingText={t`Creating`}
              disabled={!cost.cost}
              onClick={create}
            >
              <Trans>Create vault</Trans>
            </LoadingButton>
          </ActionBar>
        </>
      )}
    </Page>
  );
}

function Page({
  onBack,
  children,
}: React.PropsWithChildren<{ onBack: () => void }>) {
  return (
    <SafeAreaView>
      <Header title={<Trans>Create a vault</Trans>} back={onBack} />
      <Container>
        <Column>{children}</Column>
      </Container>
    </SafeAreaView>
  );
}

function EverydaySummary({
  count,
  threshold,
  isNew,
}: {
  count: number;
  threshold: number;
  isNew: boolean;
}) {
  if (count > 1) {
    return (
      <Trans>
        {threshold} of {count} keys, on this device
      </Trans>
    );
  }

  return isNew ? (
    <Trans>New key, on this device</Trans>
  ) : (
    <Trans>Backed up by another wallet&apos;s seed phrase</Trans>
  );
}
