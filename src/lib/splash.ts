import { OfferRecord, OfferSummary } from '@/bindings';
import { OfferState } from '@/state';
import BigNumber from 'bignumber.js';

/**
 * Whether an offer requests anything of value. One that doesn't could be taken
 * for free by anyone who sees it. The amount of a requested NFT or option isn't
 * saved, so only a token's is checked.
 */
export function requestsValue(offer: OfferSummary | OfferState): boolean {
  if ('taker' in offer) {
    return offer.taker.some(
      ({ asset, amount }) =>
        asset.kind !== 'token' || !BigNumber(amount).isZero(),
    );
  }

  const { tokens, nfts, options } = offer.requested;

  return (
    tokens.some(({ amount }) => BigNumber(amount).gt(0)) ||
    nfts.some(Boolean) ||
    options.some(Boolean)
  );
}

/**
 * Whether an offer can be shared on the Splash network. Partial offers are left
 * out, since Splash's documentation doesn't cover them. The backend checks this
 * again when the offer is submitted.
 */
export function canSubmitToSplash({
  status,
  summary,
}: Pick<OfferRecord, 'status' | 'summary'>): boolean {
  return status === 'active' && !summary.partial && requestsValue(summary);
}
