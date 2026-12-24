import { VaultInfo } from '@/bindings';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { useDismissedNotice } from '@/hooks/useDismissedNotice';
import { Trans } from '@lingui/react/macro';
import { TriangleAlert } from 'lucide-react';

/**
 * Says so if the user's recovery was stopped from somewhere else, which the everyday key can do at any
 * time. That could happen long after it started, or while Sage is closed.
 */
export function StoppedRecoveryNotice({ vault }: { vault: VaultInfo }) {
  const { vault_id: vaultId, state, setup, stopped_recovery: id } = vault;
  const [isDismissed, dismiss] = useDismissedNotice('stopped', vaultId, id);

  if (state !== 'active' || setup === null || id === null || isDismissed) {
    return null;
  }

  return (
    <Alert role='status' variant='warning'>
      <TriangleAlert className='h-4 w-4' aria-hidden='true' />
      <AlertTitle>
        <Trans>Your recovery was stopped</Trans>
      </AlertTitle>
      <AlertDescription>
        <p>
          <Trans>
            Somebody stopped it with the vault&apos;s everyday key. If that
            wasn&apos;t you, they can also send from the vault.
          </Trans>
        </p>
        <Button className='mt-3' variant='outline' onClick={dismiss}>
          <Trans>Dismiss</Trans>
        </Button>
      </AlertDescription>
    </Alert>
  );
}
