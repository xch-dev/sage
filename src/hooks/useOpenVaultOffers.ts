import { commands, OfferRecord } from '@/bindings';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { canCancelOffer, isPartialOffer } from '@/lib/partialOffers';
import { fetchLeftoverCoins } from '@/lib/reservedCoins';
import { useEffect, useState } from 'react';

interface OpenOffers {
  /** The ones that end by themselves once the vault's keys change. */
  ending: OfferRecord[];
  /** The ones that somebody could still take afterwards, since their coins were set aside. */
  takeable: OfferRecord[];
  /** Takeable ones that can't be cancelled yet, such as while their coins are being set aside. */
  stuck: OfferRecord[];
  /** Whether coins are set aside for offers that this wallet doesn't have, which somebody may still
   *  be able to take. */
  hasUnknown: boolean;
}

const isTakeable = (offer: OfferRecord) =>
  offer.reserved_coins === true || isPartialOffer(offer);

/** The open vault's offers, by what changing its keys does to them. It's `null` while they load. */
export function useOpenVaultOffers(): OpenOffers | null {
  const { addError } = useErrors();
  const [offers, setOffers] = useState<OpenOffers | null>(null);

  useEffect(() => {
    let isCancelled = false;

    Promise.all([
      commands.getOffers({ status: 'active' }),
      commands.getOffers({ status: 'pending' }),
      fetchLeftoverCoins(addError),
    ])
      .then(([active, pending, leftovers]) => {
        if (isCancelled) return;
        const offers = [...active.offers, ...pending.offers];
        const takeable = offers.filter(isTakeable);
        setOffers({
          ending: offers.filter((offer) => !isTakeable(offer)),
          takeable: takeable.filter(canCancelOffer),
          stuck: takeable.filter((offer) => !canCancelOffer(offer)),
          hasUnknown: leftovers.some((coin) => coin.isTakeable),
        });
      })
      .catch((error) => addError(toCustomError(error)));

    return () => {
      isCancelled = true;
    };
  }, [addError]);

  return offers;
}
