import { commands, OfferRecord, ReservedCoin } from '@/bindings';
import { CustomError } from '@/contexts/ErrorContext';
import { fetchOfferRecords } from '@/lib/offers';
import { canCancelOffer } from '@/lib/partialOffers';

/** The coins that the open vault set aside for offers which are over, or which this wallet doesn't
 *  have. Nothing that's done with an offer gives them back. */
export async function fetchLeftoverCoins(
  onError: (error: CustomError) => void,
): Promise<ReservedCoin[]> {
  const { coins } = await commands.getReservedCoins({});
  const offerIds = [...new Set(coins.flatMap((coin) => coin.offer_id ?? []))];
  const offers = new Map(
    (await fetchOfferRecords(offerIds, onError)).map((offer) => [
      offer.offer_id,
      offer,
    ]),
  );
  return coins.filter((coin) => isLeftover(coin, offers));
}

function isLeftover(coin: ReservedCoin, offers: Map<string, OfferRecord>) {
  const offer = coin.offer_id === null ? null : offers.get(coin.offer_id);
  return !offer || (offer.status !== 'pending' && !canCancelOffer(offer));
}
