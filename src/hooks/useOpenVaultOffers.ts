import { commands, OfferRecord } from '@/bindings';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { canCancelOffer, isPartialOffer } from '@/lib/partialOffers';
import { useEffect, useState } from 'react';

interface OpenOffers {
  /** The ones that end by themselves once the vault's keys change. */
  ending: OfferRecord[];
  /** The ones that somebody could still take afterwards, since their coins were set aside. */
  takeable: OfferRecord[];
}

/** The open vault's offers, by what changing its keys does to them. It's `null` while they load. */
export function useOpenVaultOffers(): OpenOffers | null {
  const { addError } = useErrors();
  const [offers, setOffers] = useState<OpenOffers | null>(null);

  useEffect(() => {
    let isCancelled = false;

    commands
      .getOffers({ status: 'active' })
      .then(({ offers }) => {
        if (isCancelled) return;
        const isTakeable = (offer: OfferRecord) =>
          offer.reserved_coins === true || isPartialOffer(offer);
        setOffers({
          ending: offers.filter((offer) => !isTakeable(offer)),
          takeable: offers.filter(
            (offer) => isTakeable(offer) && canCancelOffer(offer),
          ),
        });
      })
      .catch((error) => addError(toCustomError(error)));

    return () => {
      isCancelled = true;
    };
  }, [addError]);

  return offers;
}
