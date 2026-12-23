import {
  commands,
  VaultInfo,
  VaultOperationInfo,
  VaultOperationKind,
} from '@/bindings';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { LoadingButton } from '@/components/ui/loading-button';
import { useVault } from '@/contexts/VaultContext';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import {
  countMissingKeys,
  hasEverydayKeys,
  hasSameKeys,
  isPossibleKey,
  saveRecoveryKit,
} from '@/lib/vaults';
import { cleanKey } from '@/lib/walletKey';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Check, Clock, LoaderCircle, TriangleAlert } from 'lucide-react';
import { PropsWithChildren, ReactNode, useState } from 'react';
import { useLocalStorage } from 'usehooks-ts';
import { RaiseFeeDialog } from './RaiseFeeDialog';
import { RecoveryWordsFields } from './RecoveryWordsFields';

/** How something that Sage does to the open vault is going, and what can be done about it. */
export function OperationNotice({ vault }: { vault: VaultInfo }) {
  const { operation } = vault;
  if (!operation) return null;

  switch (operation.state) {
    case 'pending':
      return <Pending operation={operation} />;
    case 'waiting':
      // The recovery's own notice says when it's finished.
      return operation.kind === 'finish_recovery' ? null : (
        <Waiting operation={operation} />
      );
    case 'needs_key':
      return <NeedsKey vault={vault} />;
    case 'cancelling':
      return <Cancelling />;
    case 'confirming':
      return <Confirming vault={vault} operation={operation} />;
    case 'failed':
      return <Failed vaultId={vault.vault_id} operation={operation} />;
  }
}

function Notice({
  icon,
  title,
  variant,
  children,
}: PropsWithChildren<{
  icon: ReactNode;
  title: ReactNode;
  variant?: 'warning';
}>) {
  return (
    <Alert role='status' variant={variant}>
      {icon}
      <AlertTitle>{title}</AlertTitle>
      <AlertDescription>{children}</AlertDescription>
    </Alert>
  );
}

const Actions = ({ children }: PropsWithChildren) => (
  <div className='mt-3 flex flex-col gap-2 sm:flex-row'>{children}</div>
);

function Pending({ operation }: { operation: VaultOperationInfo }) {
  const [isRaising, setIsRaising] = useState(false);
  const { error, kind } = operation;

  // Nothing pays for a step of a recovery that's free, so there's no fee to raise.
  const isFree =
    operation.payer === null &&
    (kind === 'start_recovery' || kind === 'finish_recovery');

  return (
    <Notice
      icon={
        <LoaderCircle className='h-4 w-4 animate-spin' aria-hidden='true' />
      }
      title={pendingTitle(kind)}
    >
      <p>
        <Trans>
          Usually about a minute. You can close Sage. It carries on when you
          open the vault again.
        </Trans>
      </p>
      {error && (
        <p className='mt-2 wrap-anywhere text-muted-foreground'>
          <Trans>Last problem: {error}</Trans>
        </p>
      )}
      <Actions>
        {!isFree && (
          <Button variant='outline' onClick={() => setIsRaising(true)}>
            <Trans>Raise Fee</Trans>
          </Button>
        )}
        <CancelButton />
      </Actions>
      {isRaising && (
        <RaiseFeeDialog
          description={
            <Trans>
              This replaces the transaction with one that pays more, and does
              the same.
            </Trans>
          }
          onClose={() => setIsRaising(false)}
        />
      )}
    </Notice>
  );
}

function pendingTitle(kind: VaultOperationKind): ReactNode {
  switch (kind) {
    case 'create':
      return <Trans>Creating Your Vault</Trans>;
    case 'change_keys':
      return <Trans>Changing the Keys</Trans>;
    case 'start_recovery':
      return <Trans>Starting the Recovery</Trans>;
    case 'stop_recovery':
      return <Trans>Stopping the Recovery</Trans>;
    case 'finish_recovery':
      return <Trans>Finishing the Recovery</Trans>;
  }
}

function Waiting({ operation }: { operation: VaultOperationInfo }) {
  return (
    <Notice
      icon={<Clock className='h-4 w-4' aria-hidden='true' />}
      title={<Trans>Waiting for an Earlier Transaction</Trans>}
    >
      <p>
        {operation.kind === 'change_keys' ? (
          <Trans>
            The keys change once everything that you sent before is confirmed or
            has expired. You can&apos;t send anything else until then.
          </Trans>
        ) : (
          <Trans>
            Sage carries on once everything that you sent before is confirmed or
            has expired.
          </Trans>
        )}
      </p>
      <Actions>
        <CancelButton />
      </Actions>
    </Notice>
  );
}

function NeedsKey({ vault: { setup } }: { vault: VaultInfo }) {
  const { refreshVault } = useVault();
  const count = setup ? countMissingKeys(setup.recovery) : 1;
  const [words, setWords] = useState<string[]>(() =>
    Array.from({ length: count }, () => ''),
  );
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    setPending(true);
    setError(null);

    try {
      await commands.continueVaultRecovery({
        recovery_keys: words.map(cleanKey),
      });
      setWords(words.map(() => ''));
      await refreshVault();
    } catch (error) {
      setError(toCustomError(error).reason);
    } finally {
      setPending(false);
    }
  };

  return (
    <Notice
      variant='warning'
      icon={<TriangleAlert className='h-4 w-4' aria-hidden='true' />}
      title={<Trans>Enter Your Recovery Words Again</Trans>}
    >
      <form onSubmit={submit} className='space-y-3'>
        <p>
          <Trans>
            The vault was used for something else, so the recovery has to be
            signed again. Sage didn&apos;t keep a copy of the words.
          </Trans>
        </p>
        <RecoveryWordsFields words={words} onChange={setWords} error={error} />
        <Actions>
          <LoadingButton
            type='submit'
            loading={pending}
            loadingText={t`Signing`}
            disabled={!words.every(isPossibleKey)}
          >
            <Trans>Continue</Trans>
          </LoadingButton>
          <CancelButton />
        </Actions>
      </form>
    </Notice>
  );
}

function Cancelling() {
  return (
    <Notice
      icon={<Clock className='h-4 w-4' aria-hidden='true' />}
      title={<Trans>Cancelled, but Not Final Yet</Trans>}
    >
      <Trans>
        Sage no longer submits it, but it could still go through for a while.
        Keep all of the vault&apos;s keys until this message is gone.
      </Trans>
    </Notice>
  );
}

function Confirming({
  vault,
  operation: { kind, target, confirmations, required_confirmations: required },
}: {
  vault: VaultInfo;
  operation: VaultOperationInfo;
}) {
  if (kind === 'start_recovery') {
    // A recovery that's running has a notice of its own. Another device could also have finished it.
    const isStopped =
      !vault.recovery &&
      vault.setup !== null &&
      target !== null &&
      !hasSameKeys(vault.setup.everyday, target.everyday);
    return isStopped ? <StoppedElsewhere /> : null;
  }

  return (
    <Notice
      icon={<Check className='h-4 w-4' aria-hidden='true' />}
      title={<ConfirmedTitle vault={vault} kind={kind} />}
    >
      <p>
        <Trans>
          The newest blocks can still be undone. This is final after {required}{' '}
          of them, which takes about 10 minutes. So far, {confirmations} have
          passed.
        </Trans>{' '}
        {kind === 'stop_recovery' ? (
          <Trans>
            If you didn&apos;t replace the recovery key, whoever has it can
            start again.
          </Trans>
        ) : (
          kind !== 'create' && <Trans>Keep the old keys until then.</Trans>
        )}
      </p>
      {kind !== 'create' && <SaveNewKit />}
    </Notice>
  );
}

/** The everyday key can stop a recovery from anywhere. */
function StoppedElsewhere() {
  return (
    <Notice
      variant='warning'
      icon={<TriangleAlert className='h-4 w-4' aria-hidden='true' />}
      title={<Trans>Your recovery was stopped</Trans>}
    >
      <Trans>
        Somebody stopped it with the vault&apos;s everyday key. If that
        wasn&apos;t you, they can also send from the vault.
      </Trans>
    </Notice>
  );
}

function ConfirmedTitle({
  vault,
  kind,
}: {
  vault: VaultInfo;
  kind: Exclude<VaultOperationKind, 'start_recovery'>;
}) {
  switch (kind) {
    case 'create':
      return <Trans>Your vault is new</Trans>;
    case 'change_keys':
      return <Trans>The keys have changed</Trans>;
    case 'stop_recovery':
      return <Trans>The recovery was stopped</Trans>;
    case 'finish_recovery':
      return hasEverydayKeys(vault) ? (
        <Trans>Your new everyday key is in charge</Trans>
      ) : (
        <Trans>The recovery is finished</Trans>
      );
  }
}

/** The kit says which keys the vault has, so an old one is out of date after they change. */
function SaveNewKit() {
  const { wallet } = useWallet();
  const { addError } = useErrors();
  if (!wallet) return null;

  const save = () => {
    saveRecoveryKit(wallet.name).catch((error) =>
      addError(toCustomError(error)),
    );
  };

  return (
    <Actions>
      <Button variant='outline' onClick={save}>
        <Trans>Save Your New Recovery Kit</Trans>
      </Button>
    </Actions>
  );
}

function Failed({
  vaultId,
  operation: { kind, started_at },
}: {
  vaultId: string;
  operation: VaultOperationInfo;
}) {
  const id = `${vaultId} ${kind} ${started_at}`;
  const [dismissed, setDismissed] = useLocalStorage<string | null>(
    'dismissedVaultFailure',
    null,
  );

  if (dismissed === id) return null;

  return (
    <Notice
      variant='warning'
      icon={<TriangleAlert className='h-4 w-4' aria-hidden='true' />}
      title={failedTitle(kind)}
    >
      <p>
        <Trans>
          The vault was used or changed in another way first, so this can&apos;t
          happen anymore. Look at its keys, and try again if you still need to.
        </Trans>
      </p>
      <Actions>
        <Button variant='outline' onClick={() => setDismissed(id)}>
          <Trans>Dismiss</Trans>
        </Button>
      </Actions>
    </Notice>
  );
}

function failedTitle(kind: VaultOperationKind): ReactNode {
  switch (kind) {
    case 'create':
      return <Trans>This vault wasn&apos;t created</Trans>;
    case 'change_keys':
      return <Trans>The keys weren&apos;t changed</Trans>;
    case 'start_recovery':
      return <Trans>The recovery didn&apos;t start</Trans>;
    case 'stop_recovery':
      return <Trans>The recovery wasn&apos;t stopped</Trans>;
    case 'finish_recovery':
      return <Trans>The recovery wasn&apos;t finished by Sage</Trans>;
  }
}

/** Cancels what's being done to the vault, which takes no transaction. */
export function CancelButton({ label }: { label?: ReactNode }) {
  const { refreshVault } = useVault();
  const [isOpen, setIsOpen] = useState(false);
  const [pending, setPending] = useState(false);
  const { addError } = useErrors();

  const cancel = async () => {
    setPending(true);

    try {
      await commands.cancelVaultOperation({ fee: '0', auto_submit: true });
      await refreshVault();
    } catch (error) {
      addError(toCustomError(error));
    } finally {
      setPending(false);
      setIsOpen(false);
    }
  };

  return (
    <>
      <Button type='button' variant='ghost' onClick={() => setIsOpen(true)}>
        {label ?? <Trans>Cancel</Trans>}
      </Button>
      <Dialog open={isOpen} onOpenChange={setIsOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              <Trans>Cancel this?</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>
                Sage stops submitting it. If it was already submitted, it could
                still go through until the vault is used for something else or
                it expires.
              </Trans>
            </DialogDescription>
          </DialogHeader>
          <DialogFooter className='gap-2'>
            <Button
              type='button'
              variant='outline'
              disabled={pending}
              onClick={() => setIsOpen(false)}
            >
              <Trans>Keep Going</Trans>
            </Button>
            <LoadingButton
              type='button'
              variant='destructive'
              loading={pending}
              loadingText={t`Cancelling`}
              onClick={cancel}
            >
              <Trans>Cancel It</Trans>
            </LoadingButton>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
