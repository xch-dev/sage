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
  /** Whether it's at the second step, which checks what the user wrote down. */
  isChecking: boolean;
  onCheckingChange: (isChecking: boolean) => void;
  onBack: () => void;
  onDone: () => void;
}

/** The two steps that make a new recovery key: write its words down, and check them. */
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
          <Trans>I wrote them down</Trans>
        </Button>
      </ActionBar>
    </>
  );
}

/** The words of a new recovery key, for the user to write down. */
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
      title={<Trans>Write down your recovery key</Trans>}
      description={
        <Trans>
          You&apos;ll need these words if you lose this device or your everyday
          key. Keep a copy somewhere else, like on paper at home. If you lose
          both keys, nobody can get you back in.
        </Trans>
      }
      mnemonic={mnemonic}
      onRegenerate={onRegenerate}
    >
      <SwitchRow
        label={<Trans>Keep a copy in Sage too</Trans>}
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
