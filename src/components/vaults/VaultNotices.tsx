import { VaultInfo } from '@/bindings';
import { Panel } from '@/components/PageLayout';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { useVault } from '@/contexts/VaultContext';
import { describeKeyKind, hasEverydayKeys } from '@/lib/vaults';
import { Trans } from '@lingui/react/macro';
import { Clock, Info, ShieldAlert } from 'lucide-react';
import { useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { AddVaultKeyDialog } from './AddVaultKeyDialog';
import { OperationNotice } from './OperationNotice';
import { RecoveryNotice } from './RecoveryNotice';

/** Everything that the user has to know about the open vault, or do about it. */
export function VaultNotices() {
  const { vault } = useVault();
  if (!vault) return null;

  // Once one of these is on its way, there's nothing left to decide about the recovery.
  const isEndingRecovery =
    vault.operation?.state === 'pending' &&
    (vault.operation.kind === 'stop_recovery' ||
      vault.operation.kind === 'finish_recovery');

  return (
    <>
      <StateNotice vault={vault} />
      <OperationNotice vault={vault} />
      {vault.recovery && !isEndingRecovery && (
        <RecoveryNotice vault={vault} recovery={vault.recovery} />
      )}
    </>
  );
}

function StateNotice({ vault }: { vault: VaultInfo }) {
  if (vault.state === 'closed') {
    return (
      <Alert variant='destructive'>
        <ShieldAlert className='h-4 w-4' />
        <AlertTitle>
          <Trans>This vault was closed</Trans>
        </AlertTitle>
        <AlertDescription>
          <Trans>
            Its everyday key ended it for good. Nothing at its address can be
            spent anymore, so don&apos;t send anything to it.
          </Trans>
        </AlertDescription>
      </Alert>
    );
  }

  if (vault.state === 'not_synced') {
    return (
      <Alert>
        <Clock className='h-4 w-4' />
        <AlertTitle>
          <Trans>Looking for this vault</Trans>
        </AlertTitle>
        <AlertDescription>
          <Trans>
            Sage has to find out how the vault is set up now before you can send
            from it.
          </Trans>
        </AlertDescription>
      </Alert>
    );
  }

  if (vault.state !== 'active' || hasEverydayKeys(vault)) return null;

  return vault.setup === null ? <UnknownSetup /> : <ViewOnly vault={vault} />;
}

function UnknownSetup() {
  return (
    <Alert variant='warning'>
      <Info className='h-4 w-4' />
      <AlertTitle>
        <Trans>Sage doesn&apos;t know how this vault is set up</Trans>
      </AlertTitle>
      <AlertDescription>
        <Trans>
          Another app changed it without leaving a description that Sage can
          read. You can see what&apos;s in it, but only that app can send from
          it.
        </Trans>
      </AlertDescription>
    </Alert>
  );
}

function ViewOnly({ vault }: { vault: VaultInfo }) {
  const navigate = useNavigate();
  const [isAdding, setIsAdding] = useState(false);
  if (!vault.setup) return null;

  const { everyday, recovery } = vault.setup;
  const other = everyday.keys.find((key) => key.kind !== 'bls');
  const otherKind = other && describeKeyKind(other);
  const canRecover = recovery.keys.some((key) => key.kind === 'bls');

  return (
    <Panel title={<Trans>You can view this vault, but not send from it</Trans>}>
      <p className='text-sm text-muted-foreground'>
        {otherKind ? (
          <Trans>
            It&apos;s controlled by a key that Sage can&apos;t use yet (
            {otherKind}).
          </Trans>
        ) : (
          <Trans>Sage doesn&apos;t have its everyday key.</Trans>
        )}{' '}
        {canRecover && (
          <Trans>
            If you have its recovery words, you can move control to a new key in
            Sage.
          </Trans>
        )}
      </p>
      <div className='flex flex-col gap-2 sm:flex-row'>
        {canRecover && (
          <Button
            className='h-11 sm:h-9'
            onClick={() => navigate('/keys/recover')}
          >
            <Trans>Recover with my words</Trans>
          </Button>
        )}
        <Button
          variant='outline'
          className='h-11 sm:h-9'
          onClick={() => setIsAdding(true)}
        >
          <Trans>Add a key</Trans>
        </Button>
      </div>
      {isAdding && <AddVaultKeyDialog onClose={() => setIsAdding(false)} />}
    </Panel>
  );
}
