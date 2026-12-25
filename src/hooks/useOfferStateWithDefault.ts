import { OfferState, useOfferState } from '@/state';
import { useVault } from '@/contexts/VaultContext';
import { useWallet } from '@/contexts/WalletContext';
import { VAULT_OFFER_DAYS } from '@/lib/vaults';
import { useCallback, useMemo } from 'react';
import { useDefaultFee } from './useDefaultFee';
import { useDefaultOfferExpiry } from './useDefaultOfferExpiry';
import { useDefaultOfferSplit } from './useDefaultOfferSplit';

export default function useOfferStateWithDefault() {
  const { expiry } = useDefaultOfferExpiry();
  const { splitByDefault } = useDefaultOfferSplit();
  const { fee: defaultFee } = useDefaultFee();
  const { isVault } = useWallet();
  const { vault } = useVault();
  // A vault sets coins aside instead of splitting them, and only if it has to.
  const preSplit = isVault
    ? vault !== null && vault.offer_mode !== 'normal'
    : splitByDefault;

  const offerState = useOfferState();

  const state: OfferState = useMemo(
    () =>
      offerState ?? {
        fee: '',
        offered: {
          tokens: [],
          nfts: [],
          options: [],
        },
        requested: {
          tokens: [],
          nfts: [],
          options: [],
        },
        expiration: expiry.enabled
          ? expiry
          : isVault
            ? { days: VAULT_OFFER_DAYS.toString(), hours: '0', minutes: '0' }
            : null,
        splitNftOffers: false,
        preSplit,
        preSplitFee: defaultFee,
      },
    [expiry, offerState, isVault, preSplit, defaultFee],
  );

  const setState = useCallback(
    (newState: Partial<OfferState> | null) => {
      if (!newState) {
        useOfferState.setState(null);
        return;
      }

      if (!offerState) {
        newState = {
          ...state,
          ...newState,
        };
      }
      useOfferState.setState(newState);
    },
    [offerState, state],
  );

  return [state, setState] as const;
}
