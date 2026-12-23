import { commands, VaultKeyRole } from '@/bindings';
import { useVault } from '@/contexts/VaultContext';
import { useWallet } from '@/contexts/WalletContext';
import { t } from '@lingui/core/macro';
import { useCallback, useState } from 'react';
import { toast } from 'react-toastify';

/** Lets Sage use a key that the open vault already has. */
export function useAttachVaultKey() {
  const { setWallet } = useWallet();
  const { refreshVault } = useVault();
  const [pending, setPending] = useState(false);

  const attach = useCallback(
    async (key: string) => {
      setPending(true);

      try {
        const { role } = await commands.addVaultKey({ key });
        const { wallet } = await commands.getWallet({});
        setWallet(wallet);
        await refreshVault();
        toast.success(addedMessage(role));
      } finally {
        setPending(false);
      }
    },
    [setWallet, refreshVault],
  );

  return { attach, pending };
}

function addedMessage(role: VaultKeyRole): string {
  switch (role) {
    case 'everyday':
      return t`Everyday key added`;
    case 'recovery':
      return t`Recovery key added`;
    case 'replaced_recovery':
      return t`Recovery key added, but the recovery that's running replaces it`;
    case 'former_recovery':
      return t`This key no longer recovers the vault, because it was replaced`;
    case 'none':
      return t`Key added, but Sage can't tell what it does in this vault`;
  }
}
