import { commands, StopVaultRecovery, VaultInfo } from '@/bindings';
import { ActionBar, DetailLine, Panel, Steps } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import { LoadingButton } from '@/components/ui/loading-button';
import { RecoveryWordsSteps } from '@/components/vaults/RecoveryWordsPanel';
import { VaultPage } from '@/components/vaults/VaultPage';
import { VaultPaymentPanel } from '@/components/vaults/VaultPaymentPanel';
import { useVault } from '@/contexts/VaultContext';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { useNewWords } from '@/hooks/useNewWords';
import { useStepFocus } from '@/hooks/useStepFocus';
import { useVaultPayment, VaultPaymentParams } from '@/hooks/useVaultPayment';
import { toCustomError } from '@/lib/errors';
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
  !isChangingVault(vault);

/** Stops a recovery and replaces the recovery key at once, so that whoever has the old one can't
 *  start over. */
export function ReplaceRecoveryKey() {
  const navigate = useNavigate();
  const { vault, refreshVault } = useVault();
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const { mnemonic, regenerate } = useNewWords(true);
  const [step, setStep] = useState(WORDS_STEP);
  const [saveWords, setSaveWords] = useState(true);
  const [pending, setPending] = useState(false);
  const headingRef = useStepFocus(step);

  const request = (params: VaultPaymentParams): StopVaultRecovery => ({
    recovery_keys: [mnemonic],
    recovery_threshold: 1,
    save_recovery_keys: saveWords,
    ...params,
  });

  const payment = useVaultPayment({
    canVaultPay: true,
    key: step === REVIEW_STEP ? mnemonic : null,
    request: (params) => commands.stopVaultRecovery(request(params)),
  });

  const stop = async () => {
    const { confirmed } = payment;
    if (!confirmed || !(await promptIfEnabled())) return;
    setPending(true);

    try {
      await commands.stopVaultRecovery(
        request({ ...confirmed, auto_submit: true }),
      );
      navigate('/wallet');
      void refreshVault();
    } catch (error) {
      addError(toCustomError(error));
    } finally {
      setPending(false);
    }
  };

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
                Whoever has the old recovery key can&apos;t use it on this vault
                anymore. Destroy every copy of the old words once this is done.
              </Trans>
            </p>
            <DetailLine label={<Trans>Recovery Key</Trans>}>
              {saveWords ? (
                <Trans>24 new words, backed up and in Sage</Trans>
              ) : (
                <Trans>24 new words, backed up</Trans>
              )}
            </DetailLine>
            <DetailLine label={<Trans>Everyday Key</Trans>}>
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
          onDone={() => setStep(REVIEW_STEP)}
        />
      )}
    </VaultPage>
  );
}
