import { commands, events, VaultInfo } from '@/bindings';
import { useWallet } from '@/contexts/WalletContext';
import {
  createContext,
  PropsWithChildren,
  useCallback,
  useContext,
  useEffect,
  useState,
} from 'react';

interface VaultContextType {
  /** What the open vault is doing, or `null` if it isn't known yet or the wallet isn't a vault. */
  vault: VaultInfo | null;
  /** Looks again, such as after doing something to the vault. */
  refreshVault: () => Promise<void>;
}

const VaultContext = createContext<VaultContextType>({
  vault: null,
  refreshVault: async () => undefined,
});

/** Blocks and the recovery wait go by without an event. */
const REFRESH_INTERVAL = 10_000;

export function VaultProvider({ children }: PropsWithChildren) {
  const { wallet, isVault } = useWallet();
  const fingerprint = isVault && wallet ? wallet.fingerprint : null;
  const [loaded, setLoaded] = useState<{
    fingerprint: number;
    vault: VaultInfo;
  } | null>(null);

  const refreshVault = useCallback(async () => {
    if (fingerprint === null) return;

    try {
      const { vault } = await commands.getVault({});
      setLoaded({ fingerprint, vault });
    } catch (error) {
      // Another wallet may have been opened in the meantime.
      console.error('Failed to load the vault', error);
    }
  }, [fingerprint]);

  const vault = loaded?.fingerprint === fingerprint ? loaded.vault : null;
  const isBusy = Boolean(vault?.operation ?? vault?.recovery);

  useEffect(() => {
    if (fingerprint === null) return;
    void refreshVault();

    const unlisten = events.syncEvent.listen((event) => {
      switch (event.payload.type) {
        case 'vault':
        case 'coin_state':
        case 'subscribed':
          void refreshVault();
      }
    });

    return () => {
      unlisten.then((stop) => stop());
    };
  }, [fingerprint, refreshVault]);

  useEffect(() => {
    if (!isBusy) return;
    const interval = setInterval(() => void refreshVault(), REFRESH_INTERVAL);
    return () => clearInterval(interval);
  }, [isBusy, refreshVault]);

  return (
    <VaultContext.Provider value={{ vault, refreshVault }}>
      {children}
    </VaultContext.Provider>
  );
}

export const useVault = () => useContext(VaultContext);
