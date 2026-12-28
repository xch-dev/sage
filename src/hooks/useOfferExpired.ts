import { hasOfferExpired } from '@/lib/expiration';
import { useEffect, useState } from 'react';

// The longest delay setTimeout supports, so a far-off expiry is waited for in
// steps instead of firing right away.
const MAX_TIMEOUT_MS = 2 ** 31 - 1;

/**
 * Whether an offer that expires at `timestamp` (Unix seconds) has expired,
 * updated at the moment it expires, so an offer left open can't be taken
 * after that.
 */
export function useOfferExpired(timestamp: number | null | undefined) {
  const [expired, setExpired] = useState(() => hasOfferExpired(timestamp));

  useEffect(() => {
    let timeout: ReturnType<typeof setTimeout> | undefined;

    const check = () => {
      const isExpired = hasOfferExpired(timestamp);
      setExpired(isExpired);

      if (isExpired || timestamp == null) return;

      timeout = setTimeout(
        check,
        Math.min(timestamp * 1000 - Date.now(), MAX_TIMEOUT_MS),
      );
    };

    check();

    return () => clearTimeout(timeout);
  }, [timestamp]);

  return expired;
}
