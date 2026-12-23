import { commands, VaultRecoveryInfo } from '@/bindings';
import { Checkbox } from '@/components/ui/checkbox';
import { useVault } from '@/contexts/VaultContext';
import { Trans } from '@lingui/react/macro';
import { useId, useState } from 'react';
import { VaultActionDialog } from './VaultActionDialog';

/** Stops the running recovery, and keeps both keys the way they were. */
export function StopRecoveryDialog({ onClose }: { onClose: () => void }) {
  const { refreshVault } = useVault();

  return (
    <VaultActionDialog
      onClose={onClose}
      title={<Trans>Stop the recovery?</Trans>}
      description={
        <Trans>
          The vault goes back to how it was, with the same everyday key and
          recovery key. If somebody else started this, replace the recovery key
          instead, or they can start again.
        </Trans>
      }
      submitLabel={<Trans>Stop Recovery</Trans>}
      isDestructive
      canVaultPay
      request={(params) => commands.stopVaultRecovery(params)}
      onDone={refreshVault}
    />
  );
}

/** Finishes the running recovery, either now or as soon as the wait is over. */
export function FinishRecoveryDialog({
  recovery,
  whenReady,
  onClose,
}: {
  recovery: VaultRecoveryInfo;
  whenReady: boolean;
  onClose: () => void;
}) {
  const id = useId();
  const { refreshVault } = useVault();
  const [isAccepted, setIsAccepted] = useState(false);
  const needsAcceptance = recovery.finish !== 'available';

  return (
    <VaultActionDialog
      onClose={onClose}
      title={
        whenReady ? (
          <Trans>Finish it for you?</Trans>
        ) : (
          <Trans>Finish the recovery?</Trans>
        )
      }
      description={
        whenReady ? (
          <Trans>
            Sage signs this now, and submits it once the wait is over and this
            vault is open. You can still stop the recovery until then.
          </Trans>
        ) : (
          <Trans>
            The new everyday key takes over, and the old one stops working. Your
            address and funds stay where they are.
          </Trans>
        )
      }
      submitLabel={
        whenReady ? (
          <Trans>Finish It for Me</Trans>
        ) : (
          <Trans>Finish Recovery</Trans>
        )
      }
      canVaultPay={false}
      isBlocked={needsAcceptance && !isAccepted}
      request={(params) =>
        commands.finishVaultRecovery({
          ...params,
          when_ready: whenReady,
          // Finding out what it costs doesn't do anything yet.
          accept_unknown_keys: needsAcceptance,
        })
      }
      onDone={refreshVault}
    >
      {needsAcceptance && (
        <div className='tone-warning space-y-3 rounded-lg border px-4 py-3 text-sm'>
          <p>
            <FinishWarning finish={recovery.finish} />
          </p>
          <div className='flex items-start gap-3'>
            <Checkbox
              id={id}
              className='mt-0.5'
              checked={isAccepted}
              onCheckedChange={(checked) => setIsAccepted(checked === true)}
            />
            <label htmlFor={id}>
              <Trans>I started this recovery myself</Trans>
            </label>
          </div>
        </div>
      )}
    </VaultActionDialog>
  );
}

/** What's risky about finishing a recovery that Sage didn't start. */
export function FinishWarning({
  finish,
}: {
  finish: VaultRecoveryInfo['finish'];
}) {
  switch (finish) {
    case 'shared_control':
      return (
        <Trans>
          Only do this if you started this recovery. Sage has a key for the
          vault afterwards, but the recovery also lets somebody else&apos;s key
          in, or changes the recovery key or wait.
        </Trans>
      );
    case 'recover_again':
      return (
        <Trans>
          Only do this if you started this recovery. Sage doesn&apos;t have the
          new everyday key, so you&apos;d have to recover the vault again to use
          it here.
        </Trans>
      );
    default:
      return (
        <Trans>
          Only do this if you started this recovery. Sage has none of the keys
          that control the vault afterwards, so you need another copy of them.
        </Trans>
      );
  }
}
