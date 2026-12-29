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
  CustodyKeysField,
  NEW_CUSTODY_KEY,
} from '@/components/vaults/CustodyKeysField';
import { RecoveryWaitField } from '@/components/vaults/RecoveryWaitField';
import { RecoveryWordsSteps } from '@/components/vaults/RecoveryWordsPanel';
import { UnitAmount, VaultCostPanel } from '@/components/vaults/VaultCostPanel';
import {
  WalletNameField,
  WalletNameValues,
} from '@/components/WalletNameField';
import { useAddWallet } from '@/hooks/useAddWallet';
import { useBiometric } from '@/hooks/useBiometric';
import { useDefaultFee } from '@/hooks/useDefaultFee';
import { useRecoveryWords } from '@/hooks/useNewWords';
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
  const [custody, setCustody] = useState(NEW_CUSTODY_KEY);
  const [waitHours, setWaitHours] = useState(
    DEFAULT_RECOVERY_WAIT_HOURS.toString(),
  );
  const [saveWords, setSaveWords] = useState(true);
  const [payer, setPayer] = useState<number | null>(null);
  const [fee, setFee] = useState(defaultFee);
  const { mnemonic, regenerate, verifiedWords, confirmWords } =
    useRecoveryWords();
  const headingRef = useStepFocus(step);

  const form = useForm<WalletNameValues>({
    defaultValues: { name: '', emoji: null },
  });

  const { name, emoji } = form.watch();
  const wait = parseWait(waitHours);
  const waitText = formatWait(wait ?? 0);

  const request = (
    payer: number | null,
    fee: FeeParams,
    auto_submit: boolean,
  ): CreateVaultRequest => ({
    name: name.trim(),
    custody_keys: custody.keys,
    custody_threshold: custody.threshold,
    recovery_keys: [verifiedWords],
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
    step === REVIEW_STEP && verifiedWords ? String(payer) : null,
    (fee) => commands.createVault(request(payer, fee, false)),
  );

  const create = async () => {
    if (!cost.cost || !(await promptIfEnabled())) return;
    // Exactly what was shown is paid, or nothing happens.
    const fee = { fee: cost.cost.fee.toString(), fee_per_cost: null };
    addWallet(
      commands.createVault(request(cost.cost.payer.fingerprint, fee, true)),
      '/vault/new',
    );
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
              <Trans>Create a Wallet</Trans>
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
        names={[t`Name`, t`Recovery Key`, t`Verify`, t`Review`]}
      />
      {step === NAME_STEP && (
        <Form {...form}>
          <form
            onSubmit={form.handleSubmit(() => setStep(WORDS_STEP))}
            className='space-y-4'
          >
            <Panel ref={headingRef} title={<Trans>Name Your Vault</Trans>}>
              <WalletNameField />
            </Panel>
            <Panel title={<Trans>Your vault has two keys</Trans>}>
              <InfoRow
                icon={KeyRound}
                title={<Trans>Custody Key</Trans>}
                description={
                  <Trans>
                    Approves everything you send. Sage makes a new one and keeps
                    it on this device.
                  </Trans>
                }
              />
              <InfoRow
                icon={LifeBuoy}
                title={<Trans>Recovery Key</Trans>}
                description={
                  <Trans>
                    Gets you back in if you lose the custody key. It&apos;s 24
                    words, which you&apos;ll back up next.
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
            <Disclosure label={<Trans>Advanced</Trans>}>
              <CustodyKeysField
                value={custody}
                onChange={setCustody}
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
      {(step === WORDS_STEP || step === CHECK_STEP) && (
        <RecoveryWordsSteps
          ref={headingRef}
          isChecking={step === CHECK_STEP}
          onCheckingChange={(isChecking) =>
            setStep(isChecking ? CHECK_STEP : WORDS_STEP)
          }
          mnemonic={mnemonic}
          onRegenerate={regenerate}
          isSaved={saveWords}
          onSavedChange={setSaveWords}
          onBack={() => setStep(NAME_STEP)}
          onDone={() => {
            confirmWords();
            setStep(REVIEW_STEP);
          }}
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
            <DetailLine label={<Trans>Custody Key</Trans>}>
              <CustodySummary
                count={custody.keys.length}
                threshold={custody.threshold}
                isNew={custody.keys.every((key) => key.kind === 'new')}
              />
            </DetailLine>
            <DetailLine label={<Trans>Recovery Key</Trans>}>
              {saveWords ? (
                <Trans>24 words, backed up and in Sage</Trans>
              ) : (
                <Trans>24 words, backed up</Trans>
              )}
            </DetailLine>
            <DetailLine label={<Trans>Recovery Wait</Trans>}>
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
              <DetailLine label={<Trans>Vault Coin</Trans>}>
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
              <Trans>Create Vault</Trans>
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
      <Header title={<Trans>Create Vault</Trans>} back={onBack} />
      <Container>
        <Column>{children}</Column>
      </Container>
    </SafeAreaView>
  );
}

function CustodySummary({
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
