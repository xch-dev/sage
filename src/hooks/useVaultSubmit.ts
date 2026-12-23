import { CustomError } from '@/contexts/ErrorContext';
import { useBiometric } from '@/hooks/useBiometric';
import { toCustomError } from '@/lib/errors';
import { useState } from 'react';

export interface VaultSubmission {
  pending: boolean;
  submit: (action: () => Promise<void>) => Promise<void>;
}

/** Does something to a vault that was agreed to, once it's certain that it's the user. */
export function useVaultSubmit(
  onError: (error: CustomError) => void,
): VaultSubmission {
  const { promptIfEnabled } = useBiometric();
  const [pending, setPending] = useState(false);

  const submit = async (action: () => Promise<void>) => {
    if (!(await promptIfEnabled())) return;
    setPending(true);

    try {
      await action();
    } catch (error) {
      onError(toCustomError(error));
    } finally {
      setPending(false);
    }
  };

  return { pending, submit };
}
