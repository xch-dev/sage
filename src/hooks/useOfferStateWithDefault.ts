import { OfferState, useOfferState } from '@/state';
import { useCallback, useMemo } from 'react';
import { useDefaultFee } from './useDefaultFee';
import { useDefaultOfferExpiry } from './useDefaultOfferExpiry';
import { useDefaultOfferSplit } from './useDefaultOfferSplit';

export default function useOfferStateWithDefault() {
  const { expiry } = useDefaultOfferExpiry();
  const { splitByDefault } = useDefaultOfferSplit();
  const { fee: defaultFee } = useDefaultFee();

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
        expiration: expiry.enabled ? expiry : null,
        splitNftOffers: false,
        preSplit: splitByDefault,
        preSplitFee: defaultFee,
      },
    [expiry, offerState, splitByDefault, defaultFee],
  );

  const setState = useCallback(
    (
      newState:
        Partial<OfferState> | ((current: OfferState) => OfferState) | null,
    ) => {
      if (!newState) {
        useOfferState.setState(null);
        return;
      }

      // An update applies to the latest stored state, so several in one event all count.
      if (typeof newState === 'function') {
        const update = newState;
        useOfferState.setState((current) => update(current ?? state));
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
