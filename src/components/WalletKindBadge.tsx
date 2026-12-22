import { Badge } from '@/components/ui/badge';
import { WalletAccess } from '@/lib/walletKind';
import { Trans } from '@lingui/react/macro';
import { Eye, Snowflake } from 'lucide-react';

/** Marks a wallet that can't sign by itself. Wallets with their keys here are the usual case and
 *  have no badge, and neither do wallets whose key is still loading. */
export function WalletKindBadge({ access }: { access: WalletAccess | null }) {
  if (access === null || access === 'signing') return null;

  // Takes the color of the text around it, since a list row's changes when it's highlighted.
  return (
    <Badge
      variant='outline'
      className='shrink-0 gap-1 whitespace-nowrap border-current/30 font-medium text-inherit'
    >
      <WalletKind access={access} />
    </Badge>
  );
}

function WalletKind({ access }: { access: Exclude<WalletAccess, 'signing'> }) {
  switch (access) {
    case 'watch':
      return (
        <>
          <Eye className='h-3 w-3' aria-hidden='true' />
          <Trans>Watch only</Trans>
        </>
      );
    case 'cold':
      return (
        <>
          <Snowflake className='h-3 w-3' aria-hidden='true' />
          <Trans>Cold</Trans>
        </>
      );
  }
}
