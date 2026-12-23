import { commands, VaultInfo, VaultOperationInfo } from '@/bindings';
import { AddressCard } from '@/components/AddressCard';
import Container from '@/components/Container';
import Header from '@/components/Header';
import { ActionBar, Column, Panel } from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { LoadingButton } from '@/components/ui/loading-button';
import { RecoveryKit } from '@/components/vaults/RecoveryKit';
import { VaultFeeDialog } from '@/components/vaults/VaultFeeDialog';
import { useVault } from '@/contexts/VaultContext';
import { useWallet } from '@/contexts/WalletContext';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { isCreatingVault } from '@/lib/vaults';
import {
  logoutAndUpdateState,
  updateSyncStatus,
  useWalletState,
} from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Check, Info, LoaderCircle, TriangleAlert } from 'lucide-react';
import { useEffect, useState } from 'react';
import { Navigate, useNavigate } from 'react-router-dom';

/** How long to wait before offering to do something about a creation that isn't confirmed. */
const SLOW_AFTER = 3 * 60 * 1000;

/** Waits for the open vault to be created, and then shows how to receive with it and find it again. */
export default function NewVault() {
  const navigate = useNavigate();
  const { wallet, isVault } = useWallet();
  const { vault } = useVault();

  if (!wallet || !isVault) return <Navigate to='/' replace />;

  const leave = () => logoutAndUpdateState().then(() => navigate('/'));
  const operation = vault?.operation;

  return (
    <SafeAreaView>
      <Header title={`${wallet.emoji ?? ''} ${wallet.name}`} back={leave} />
      <Container>
        <Column>
          {vault === null ? null : isCreatingVault(vault) && operation ? (
            <Creation operation={operation} />
          ) : (
            <Ready vault={vault} name={wallet.name} />
          )}
        </Column>
      </Container>
    </SafeAreaView>
  );
}

function Creation({ operation }: { operation: VaultOperationInfo }) {
  switch (operation.state) {
    case 'failed':
      return <Failed />;
    case 'cancelling':
      return <Cancelling />;
    default:
      return <Pending operation={operation} />;
  }
}

function Progress({
  title,
  children,
}: React.PropsWithChildren<{ title: React.ReactNode }>) {
  return (
    <Panel>
      <div className='flex items-center gap-3' role='status'>
        <LoaderCircle
          className='h-6 w-6 shrink-0 animate-spin text-primary'
          aria-hidden='true'
        />
        <div>
          <h2 className='font-heading font-semibold'>{title}</h2>
          <p className='text-sm text-muted-foreground'>{children}</p>
        </div>
      </div>
    </Panel>
  );
}

function Pending({ operation: { error } }: { operation: VaultOperationInfo }) {
  const { refreshVault } = useVault();
  const [isSlow, setIsSlow] = useState(false);
  const [dialog, setDialog] = useState<'raise' | 'cancel' | null>(null);

  useEffect(() => {
    const timeout = setTimeout(() => setIsSlow(true), SLOW_AFTER);
    return () => clearTimeout(timeout);
  }, []);

  const close = () => setDialog(null);

  return (
    <>
      <Progress title={<Trans>Creating your vault</Trans>}>
        <Trans>
          Usually about a minute. You can close Sage. It carries on when you
          open the vault again.
        </Trans>
      </Progress>
      <Alert>
        <Info className='h-4 w-4' />
        <AlertTitle>
          {isSlow || error ? (
            <Trans>Still waiting</Trans>
          ) : (
            <Trans>Taking longer than usual?</Trans>
          )}
        </AlertTitle>
        <AlertDescription>
          <p>
            <Trans>
              If the network is busy, a higher fee helps. If you give up, your
              coins go back to the wallet that pays and your keys are kept.
            </Trans>
          </p>
          {error && (
            <p className='mt-2 wrap-anywhere text-muted-foreground'>
              <Trans>Last answer from the network: {error}</Trans>
            </p>
          )}
          <div className='mt-3 flex flex-col gap-2 sm:flex-row'>
            <Button variant='outline' onClick={() => setDialog('raise')}>
              <Trans>Raise the fee</Trans>
            </Button>
            <Button variant='ghost' onClick={() => setDialog('cancel')}>
              <Trans>Give up</Trans>
            </Button>
          </div>
        </AlertDescription>
      </Alert>
      {dialog === 'raise' && (
        <VaultFeeDialog
          open
          onOpenChange={close}
          title={<Trans>Raise the fee</Trans>}
          description={
            <Trans>
              This replaces the transaction with one that pays more. The vault
              and its address stay the same.
            </Trans>
          }
          submitLabel={<Trans>Raise the fee</Trans>}
          request={(fee, auto_submit) =>
            commands.raiseVaultOperationFee({ ...fee, auto_submit })
          }
          onDone={refreshVault}
        />
      )}
      {dialog === 'cancel' && (
        <CancelDialog
          title={<Trans>Give up on this vault?</Trans>}
          submitLabel={<Trans>Give up</Trans>}
          onClose={close}
        />
      )}
    </>
  );
}

function Cancelling() {
  const [isOpen, setIsOpen] = useState(false);

  return (
    <>
      <Progress title={<Trans>Giving up on this vault</Trans>}>
        <Trans>
          The coins that would have paid for it are going back to your wallet.
          Until that&apos;s final, the vault could still be created.
        </Trans>
      </Progress>
      <ActionBar>
        <Button variant='outline' onClick={() => setIsOpen(true)}>
          <Trans>Raise the fee</Trans>
        </Button>
      </ActionBar>
      {isOpen && (
        <CancelDialog
          title={<Trans>Raise the fee</Trans>}
          submitLabel={<Trans>Raise the fee</Trans>}
          onClose={() => setIsOpen(false)}
        />
      )}
    </>
  );
}

/** Takes back the coins that would pay for the vault. Doing it again pays a higher fee. */
function CancelDialog({
  title,
  submitLabel,
  onClose,
}: {
  title: React.ReactNode;
  submitLabel: React.ReactNode;
  onClose: () => void;
}) {
  const { refreshVault } = useVault();

  return (
    <VaultFeeDialog
      open
      onOpenChange={onClose}
      title={title}
      description={
        <Trans>
          The coins that would pay for it go back to your wallet, which takes
          another transaction. If the vault is created first, you keep it.
        </Trans>
      }
      submitLabel={submitLabel}
      isDestructive
      request={(fee, auto_submit) =>
        commands.cancelVaultOperation({ ...fee, auto_submit })
      }
      onDone={refreshVault}
    />
  );
}

function Failed() {
  const navigate = useNavigate();
  const { wallet } = useWallet();
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const [pending, setPending] = useState(false);

  const remove = async () => {
    if (!wallet || !(await promptIfEnabled())) return;
    setPending(true);

    try {
      await commands.deleteWallet({
        fingerprint: wallet.fingerprint,
        delete_keys: false,
      });
      await logoutAndUpdateState();
      navigate('/');
    } catch (error) {
      addError(toCustomError(error));
    } finally {
      setPending(false);
    }
  };

  return (
    <Panel
      title={
        <span className='flex items-center gap-2'>
          <TriangleAlert className='h-4 w-4' aria-hidden='true' />
          <Trans>This vault wasn&apos;t created</Trans>
        </span>
      }
    >
      <p className='text-sm text-muted-foreground'>
        <Trans>
          Nothing was lost. The wallet that would have paid spent its coins on
          something else first. Sage keeps the keys that you made for this
          vault, and you can create another one.
        </Trans>
      </p>
      <ActionBar>
        <LoadingButton
          loading={pending}
          loadingText={t`Removing`}
          onClick={remove}
        >
          <Trans>Remove it from Sage</Trans>
        </LoadingButton>
      </ActionBar>
    </Panel>
  );
}

function Ready({ vault, name }: { vault: VaultInfo; name: string }) {
  const navigate = useNavigate();
  const { receive_address: address } = useWalletState((state) => state.sync);
  const isAddressKnown = address !== '' && address !== 'Unknown';
  const { operation } = vault;
  const confirmations = operation?.confirmations ?? 0;
  const required = operation?.required_confirmations ?? 0;

  // The address only becomes known once the vault is confirmed.
  useEffect(() => {
    if (!isAddressKnown) void updateSyncStatus();
  }, [isAddressKnown, vault]);

  return (
    <>
      <div className='flex items-center gap-3' role='status'>
        <div className='flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-primary text-primary-foreground'>
          <Check className='h-5 w-5' aria-hidden='true' />
        </div>
        <div>
          <h2 className='font-heading text-lg font-semibold'>
            <Trans>Your vault is ready</Trans>
          </h2>
          <p className='text-sm text-muted-foreground'>
            <Trans>This is its address. It never changes.</Trans>
          </p>
        </div>
      </div>
      {isAddressKnown && (
        <Panel>
          <AddressCard address={address} />
        </Panel>
      )}
      {operation?.kind === 'create' && (
        <Alert>
          <Info className='h-4 w-4' />
          <AlertTitle>
            <Trans>Wait a little before you move large amounts in</Trans>
          </AlertTitle>
          <AlertDescription>
            <Trans>
              The newest blocks can still be undone. This vault is final after{' '}
              {required} of them, which takes about 10 minutes. So far,{' '}
              {confirmations} have passed.
            </Trans>
          </AlertDescription>
        </Alert>
      )}
      <Panel title={<Trans>Save your recovery kit</Trans>}>
        <p className='text-sm text-muted-foreground'>
          <Trans>
            It tells Sage how to find this vault. It has no secret words in it,
            so keep it with your recovery key.
          </Trans>
        </p>
        <RecoveryKit vaultId={vault.vault_id} name={name} />
      </Panel>
      <ActionBar>
        <Button onClick={() => navigate('/wallet')}>
          <Trans>Open vault</Trans>
        </Button>
      </ActionBar>
    </>
  );
}
