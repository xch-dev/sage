import { ActionBar, SwitchRow } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import { CheckWords, WordsPanel } from '@/components/WordsBackup';
import { Trans } from '@lingui/react/macro';

interface RecoveryWordsPanelProps {
  ref?: React.Ref<HTMLHeadingElement>;
  mnemonic: string;
  onRegenerate: () => void;
  isSaved: boolean;
  onSavedChange: (isSaved: boolean) => void;
}

interface RecoveryWordsStepsProps extends RecoveryWordsPanelProps {
  ref: React.Ref<HTMLHeadingElement>;
  /** Whether it's at the second step, which checks what the user saved. */
  isChecking: boolean;
  onCheckingChange: (isChecking: boolean) => void;
  onBack: () => void;
  onDone: () => void;
}

/** The two steps that make a new recovery key: back its words up, and check them. */
export function RecoveryWordsSteps({
  ref,
  isChecking,
  onCheckingChange,
  onBack,
  onDone,
  ...panel
}: RecoveryWordsStepsProps) {
  if (isChecking) {
    return (
      <CheckWords
        headingRef={ref}
        mnemonic={panel.mnemonic}
        isRecoveryKey
        submitLabel={<Trans>Continue</Trans>}
        onBack={() => onCheckingChange(false)}
        onDone={onDone}
      />
    );
  }

  return (
    <>
      <RecoveryWordsPanel ref={ref} {...panel} />
      <ActionBar>
        <Button variant='outline' onClick={onBack}>
          <Trans>Back</Trans>
        </Button>
        <Button
          disabled={!panel.mnemonic}
          onClick={() => onCheckingChange(true)}
        >
          <Trans>Continue</Trans>
        </Button>
      </ActionBar>
    </>
  );
}

/** The words of a new recovery key, for the user to back up. */
function RecoveryWordsPanel({
  ref,
  mnemonic,
  onRegenerate,
  isSaved,
  onSavedChange,
}: RecoveryWordsPanelProps) {
  return (
    <WordsPanel
      ref={ref}
      title={<Trans>Back Up Your Recovery Key</Trans>}
      description={
        <Trans>
          You&apos;ll need these words if you lose this device or your everyday
          key. Keep a copy somewhere else, such as on paper or in a password
          manager. If you lose both keys, nobody can get you back in.
        </Trans>
      }
      mnemonic={mnemonic}
      onRegenerate={onRegenerate}
    >
      <SwitchRow
        label={<Trans>Keep a Copy in Sage</Trans>}
        description={
          <Trans>
            Handy if you only lose the everyday key. It doesn&apos;t replace the
            copy you keep elsewhere.
          </Trans>
        }
        checked={isSaved}
        onChange={onSavedChange}
      />
    </WordsPanel>
  );
}
