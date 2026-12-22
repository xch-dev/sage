import { Badge } from '@/components/ui/badge';
import { WalletAccess } from '@/lib/walletKind';
import { Trans } from '@lingui/react/macro';
import { Eye, Snowflake } from 'lucide-react';

/** Marks a wallet that can't sign by itself. Wallets with their keys here are the usual case and
 *  have no badge, and neither do wallets whose key is still loading. */
export function WalletKindBadge({ access }: { access: WalletAccess | null }) {
  if (access === null || access === 'signing') return null;

  const Icon = access === 'watch' ? Eye : Snowflake;

  return (
    <Badge
      variant='secondary'
      className='shrink-0 gap-1 whitespace-nowrap font-medium'
    >
      <Icon className='h-3 w-3' aria-hidden='true' />
      {access === 'watch' ? <Trans>Watch only</Trans> : <Trans>Cold</Trans>}
    </Badge>
  );
}
