import { OfferRecord } from '@/bindings';
import { requestsValue } from '@/lib/offerUpload';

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
