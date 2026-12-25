import { useVault } from '@/contexts/VaultContext';
import { isCreatingVault } from '@/lib/vaults';
import { Trans } from '@lingui/react/macro';

/** Why there's no address to receive at. */
export function NoAddressYet() {
  const { vault } = useVault();

  return isCreatingVault(vault) ? (
    <Trans>
      The vault gets its address once its creation is confirmed on the
      blockchain.
    </Trans>
  ) : (
    <Trans>Connecting to wallet...</Trans>
  );
}
