import { commands, VaultPayer } from '@/bindings';
import { useErrors } from '@/hooks/useErrors';
import { useEffect, useState } from 'react';

/** The wallets that can pay for a vault, richest first, or `null` while they're loading. */
export function useVaultPayers(): VaultPayer[] | null {
  const { addError } = useErrors();
  const [payers, setPayers] = useState<VaultPayer[] | null>(null);

  useEffect(() => {
    commands
      .getVaultPayers({})
      .then((data) => setPayers(data.payers))
      .catch(addError);
  }, [addError]);

  return payers;
}
