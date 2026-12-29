import { OfferRecord } from '@/bindings';
import { requestsValue } from '@/lib/offerUpload';
import { canBeFilled } from '@/lib/partialOffers';

/**
 * Whether an offer can be shared on the Splash network. The backend checks this
 * again when the offer is submitted.
 */
export function canSubmitToSplash({
  status,
  summary,
}: Pick<OfferRecord, 'status' | 'summary'>): boolean {
  if (status !== 'active') return false;

  return summary.partial
    ? canBeFilled(summary.partial)
    : requestsValue(summary);
}

/**
 * Whether what's sent to a Splash node can be read on its way there: the
 * address is plain HTTP, and isn't this device's own.
 */
export function isUnencryptedRemote(nodeUrl: string): boolean {
  let url: URL;

  try {
    url = new URL(nodeUrl);
  } catch {
    // The backend reads some addresses that can't be read here, such as one in
    // the config file with a no-break space after it, so assume the worst.
    return true;
  }

  // Parsing also rewrites other forms of these addresses, such as 127.1.
  const isThisDevice =
    url.hostname === 'localhost' ||
    url.hostname === '[::1]' ||
    /^127\.\d+\.\d+\.\d+$/.test(url.hostname);

  return url.protocol === 'http:' && !isThisDevice;
}
