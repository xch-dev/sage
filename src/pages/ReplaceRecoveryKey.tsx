import { commands, StopVaultRecovery, VaultInfo } from '@/bindings';
import { ActionBar, DetailLine, Panel, Steps } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import { LoadingButton } from '@/components/ui/loading-button';
import { RecoveryWordsSteps } from '@/components/vaults/RecoveryWordsPanel';
import { VaultPage } from '@/components/vaults/VaultPage';
import { VaultPaymentPanel } from '@/components/vaults/VaultPaymentPanel';
import { useVault } from '@/contexts/VaultContext';
import { useErrors } from '@/hooks/useErrors';
import { useRecoveryWords } from '@/hooks/useNewWords';
import { useStepFocus } from '@/hooks/useStepFocus';
import { useVaultPayment, VaultPaymentParams } from '@/hooks/useVaultPayment';
import { useVaultSubmit } from '@/hooks/useVaultSubmit';
import { isChangingVault } from '@/lib/vaults';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useState } from 'react';
import { useNavigate } from 'react-router-dom';

const WORDS_STEP = 0;
const CHECK_STEP = 1;
const REVIEW_STEP = 2;

const canReplace = (vault: VaultInfo) =>
  vault.state === 'recovering' &&
  vault.recovery?.can_stop === true &&
  // It takes the place of anything else that's still being done.
  !(vault.operation?.kind === 'stop_recovery' && isChangingVault(vault));

/** Stops a recovery and replaces the recovery key at once, so that whoever has the old one can't
 *  start over. */
export function ReplaceRecoveryKey() {
  const navigate = useNavigate();
  const { vault, refreshVault } = useVault();
  const { addError } = useErrors();
  const { mnemonic, regenerate, verifiedWords, confirmWords } =
    useRecoveryWords();
  const [step, setStep] = useState(WORDS_STEP);
  const [saveWords, setSaveWords] = useState(true);
  const { pending, submit } = useVaultSubmit(addError);
  const headingRef = useStepFocus(step);

  const request = (params: VaultPaymentParams): StopVaultRecovery => ({
    recovery_keys: [verifiedWords],
    recovery_threshold: 1,
    save_recovery_keys: saveWords,
    ...params,
  });

  const payment = useVaultPayment({
    canVaultPay: true,
    key: step === REVIEW_STEP && verifiedWords ? 'review' : null,
    request: (params) => commands.stopVaultRecovery(request(params)),
  });

  const stop = () =>
    submit(async () => {
      const { confirmed } = payment;
      if (!confirmed) return;
      await commands.stopVaultRecovery(
        request({ ...confirmed, auto_submit: true }),
      );
      navigate('/wallet');
      void refreshVault();
    });

  const leave = () => navigate('/wallet');

  return (
    <VaultPage
      title={<Trans>Stop the Recovery</Trans>}
      onBack={() => (step === WORDS_STEP ? leave() : setStep(WORDS_STEP))}
      // It stays open while it's submitted, so that an error isn't lost.
      isPossible={pending || (vault !== null && canReplace(vault))}
    >
      <Steps
        current={step}
        names={[t`New Recovery Key`, t`Verify`, t`Review`]}
      />
      {step === REVIEW_STEP ? (
        <>
          <Panel
            ref={headingRef}
            title={<Trans>Stop it and replace the recovery key?</Trans>}
          >
            <p className='text-sm text-muted-foreground'>
              <Trans>
                Once the change is confirmed, the old recovery words will no
                longer work for this vault. Keep them if another wallet or vault
                still needs them.
              </Trans>
            </p>
            <DetailLine label={<Trans>Recovery Key</Trans>}>
              {saveWords ? (
                <Trans>24 new words, backed up and in Sage</Trans>
              ) : (
                <Trans>24 new words, backed up</Trans>
              )}
            </DetailLine>
            <DetailLine label={<Trans>Custody Key</Trans>}>
              <Trans>No Change</Trans>
            </DetailLine>
            <DetailLine label={<Trans>Funds Moved</Trans>}>
              <Trans>None</Trans>
            </DetailLine>
          </Panel>
          <VaultPaymentPanel payment={payment} />
          <ActionBar>
            <Button
              variant='outline'
              disabled={pending}
              onClick={() => setStep(WORDS_STEP)}
            >
              <Trans>Back</Trans>
            </Button>
            <LoadingButton
              variant='destructive'
              loading={pending}
              loadingText={t`Stopping`}
              disabled={!payment.confirmed}
              onClick={stop}
            >
              <Trans>Stop the Recovery</Trans>
            </LoadingButton>
          </ActionBar>
        </>
      ) : (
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
          onBack={leave}
          onDone={() => {
            confirmWords();
            setStep(REVIEW_STEP);
          }}
        />
      )}
    </VaultPage>
  );
}
