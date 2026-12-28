import { OfferRecord } from '@/bindings';
import { isOneSideOffer } from '@/lib/offerUpload';

/**
 * Whether an offer can be shared on the Splash network. An offer that requests
 * nothing is left out, since anyone could take it for free, and so is a partial
 * offer, which Splash's documentation doesn't cover. The backend checks this
 * again when the offer is submitted.
 */
export function canSubmitToSplash({
  status,
  summary,
}: Pick<OfferRecord, 'status' | 'summary'>): boolean {
  return status === 'active' && !summary.partial && !isOneSideOffer(summary);
}
