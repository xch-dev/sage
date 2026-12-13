import { formatTimestamp } from '@/lib/utils';
import { Trans } from '@lingui/react/macro';

/**
 * The expiry of an offer a site asks to make. The date has a four-digit year,
 * and the time has seconds and a time zone, so that an expiry a century away
 * can't pass for one next year.
 */
export function OfferExpiry({ expiresAt }: { expiresAt: number | undefined }) {
  return (
    <div>
      <div className='font-medium mb-1'>
        <Trans>Expires</Trans>
      </div>
      <div className='text-sm'>
        {expiresAt === undefined ? (
          <Trans>Never expires</Trans>
        ) : (
          formatTimestamp(expiresAt, 'medium', 'long')
        )}
      </div>
    </div>
  );
}
