import { commands } from '@/bindings';
import { useVault } from '@/contexts/VaultContext';
import { Trans } from '@lingui/react/macro';
import { ReactNode } from 'react';
import { VaultFeeDialog } from './VaultFeeDialog';

/** Pays more for the transaction that something which is being done to the vault waits for. */
export function RaiseFeeDialog({
  description,
  onClose,
}: {
  description: ReactNode;
  onClose: () => void;
}) {
  const { refreshVault } = useVault();

  return (
    <VaultFeeDialog
      onClose={onClose}
      title={<Trans>Raise Fee</Trans>}
      description={description}
      submitLabel={<Trans>Raise Fee</Trans>}
      request={(fee, auto_submit) =>
        commands.raiseVaultOperationFee({ ...fee, auto_submit })
      }
      onDone={refreshVault}
    />
  );
}
