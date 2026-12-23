import { SwitchRow } from '@/components/PageLayout';
import { WordsPanel } from '@/components/WordsBackup';
import { Trans } from '@lingui/react/macro';

interface RecoveryWordsPanelProps {
  ref?: React.Ref<HTMLHeadingElement>;
  mnemonic: string;
  onRegenerate: () => void;
  isSaved: boolean;
  onSavedChange: (isSaved: boolean) => void;
}

/** The words of a new recovery key, for the user to write down. */
export function RecoveryWordsPanel({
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
