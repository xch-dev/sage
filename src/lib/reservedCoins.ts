import { commands, OfferRecord, ReservedCoin } from '@/bindings';
import { CustomError } from '@/contexts/ErrorContext';
import { fetchOfferRecords } from '@/lib/offers';
import { canCancelOffer } from '@/lib/partialOffers';

export interface LeftoverCoin extends ReservedCoin {
  /** Whether somebody may still be able to take the offer, since it isn't known to be over. */
  isTakeable: boolean;
}

/** The coins that the open vault set aside for offers which are over, or which this wallet doesn't
 *  have. Nothing that's done with an offer gives them back. */
export async function fetchLeftoverCoins(
  onError: (error: CustomError) => void,
): Promise<LeftoverCoin[]> {
  const { coins } = await commands.getReservedCoins({});
  const offerIds = [...new Set(coins.flatMap((coin) => coin.offer_id ?? []))];
  const offers = new Map(
    (await fetchOfferRecords(offerIds, onError)).map((offer) => [
      offer.offer_id,
      offer,
    ]),
  );
  return coins.flatMap((coin) => {
    const offer = coin.offer_id === null ? null : offers.get(coin.offer_id);
    if (offer && !isLeftBehind(offer)) return [];
    return { ...coin, isTakeable: !offer || offer.status === 'active' };
  });
}

const isLeftBehind = (offer: OfferRecord) =>
  offer.status !== 'pending' && !canCancelOffer(offer);
