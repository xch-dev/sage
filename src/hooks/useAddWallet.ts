import { commands } from '@/bindings';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { fetchState } from '@/state';
import { useState } from 'react';
import { useNavigate } from 'react-router-dom';

/** Waits for a wallet to be added, then opens it. */
export function useAddWallet() {
  const navigate = useNavigate();
  const { addError } = useErrors();
  const { setWallet } = useWallet();
  const [pending, setPending] = useState(false);

  const addWallet = async (request: Promise<unknown>) => {
    setPending(true);

    try {
      await request;
      await fetchState();
      const { wallet } = await commands.getWallet({});
      setWallet(wallet);
      navigate('/wallet');
    } catch (error) {
      addError(toCustomError(error));
    } finally {
      setPending(false);
    }
  };

  return { addWallet, pending };
}
