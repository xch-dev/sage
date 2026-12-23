import { commands, Unit } from '@/bindings';
import { useWallet } from '@/contexts/WalletContext';
import { useWalletState } from '@/state';
import { useEffect, useState } from 'react';

/** The network's own currency, even if no wallet is open. */
export function useNetworkUnit(): Unit {
  const { wallet } = useWallet();
  const openUnit = useWalletState((state) => state.sync.unit);
  const [defaultUnit, setDefaultUnit] = useState<Unit | null>(null);
  const isOpen = wallet !== null;

  useEffect(() => {
    if (isOpen) return;

    Promise.all([commands.getNetworks({}), commands.networkConfig()])
      .then(([list, config]) => {
        const network = list.networks.find(
          (network) => network.name === config.default_network,
        );
        if (network) {
          setDefaultUnit({
            ticker: network.ticker,
            precision: network.precision,
          });
        }
      })
      .catch(console.error);
  }, [isOpen]);

  return isOpen ? openUnit : (defaultUnit ?? openUnit);
}
