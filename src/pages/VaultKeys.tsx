import {
  commands,
  KeyInfo,
  VaultInfo,
  VaultKeyGroup,
  VaultSetup,
} from '@/bindings';
import Container from '@/components/Container';
import { KeyDetailsDialog } from '@/components/dialogs/KeyDetailsDialog';
import Header from '@/components/Header';
import { DetailLine, Disclosure, Panel } from '@/components/PageLayout';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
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
import { AddVaultKeyDialog } from '@/components/vaults/AddVaultKeyDialog';
import { RecoveryKit } from '@/components/vaults/RecoveryKit';
import { VaultNotices } from '@/components/vaults/VaultNotices';
import { useVault } from '@/contexts/VaultContext';
import { useWallet } from '@/contexts/WalletContext';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import {
  canUseVault,
  describeKeyKind,
  describeKeys,
  formatWait,
  shortKey,
} from '@/lib/vaults';
import { t } from '@lingui/core/macro';
import { Plural, Trans } from '@lingui/react/macro';
import { Info, KeyRound, LifeBuoy, LucideIcon } from 'lucide-react';
import { ReactNode, useState } from 'react';
import { Navigate, useNavigate } from 'react-router-dom';
import { toast } from 'react-toastify';

/** The open vault's keys, and what to do if one of them is lost. */
export function VaultKeys() {
  const { wallet, isVault } = useWallet();
  const { vault } = useVault();

  if (wallet && !isVault) return <Navigate to='/wallet' replace />;

  return (
    <>
      <Header title={<Trans>Keys &amp; Recovery</Trans>} />
      <Container>
        <div className='mx-auto w-full max-w-2xl space-y-4'>
          <VaultNotices />
          {wallet && vault && <Details vault={vault} name={wallet.name} />}
        </div>
      </Container>
    </>
  );
}

function Details({ vault, name }: { vault: VaultInfo; name: string }) {
  const navigate = useNavigate();
  const { setup } = vault;
  const [isAdding, setIsAdding] = useState(false);
  const isActive = vault.state === 'active';
  const canRecover =
    isActive && setup?.recovery.keys.some((key) => key.kind === 'bls');
  const wait = setup && formatWait(setup.recovery_wait);

  return (
    <>
      {setup && (
        <Panel
          title={<Trans>Keys</Trans>}
          action={
            canUseVault(vault) && (
              <Button
                variant='outline'
                size='sm'
                onClick={() => navigate('/keys/change')}
              >
                <Trans>Change Keys</Trans>
              </Button>
            )
          }
        >
          <KeyGroup
            icon={KeyRound}
            title={<Trans>Everyday Key</Trans>}
            description={<Trans>Approves everything you send</Trans>}
            group={setup.everyday}
          />
          <KeyGroup
            icon={LifeBuoy}
            title={<Trans>Recovery Key</Trans>}
            description={
              <Trans>Replaces a lost everyday key, which takes {wait}</Trans>
            }
            group={setup.recovery}
          />
          {!(setup.everyday.can_sign && setup.recovery.can_sign) &&
            vault.state !== 'closed' && (
              <Button
                variant='outline'
                className='h-11 w-full sm:h-9 sm:w-auto'
                onClick={() => setIsAdding(true)}
              >
                <Trans>Add a Key You Have</Trans>
              </Button>
            )}
        </Panel>
      )}
      <Panel title={<Trans>Recovery Kit</Trans>}>
        <p className='text-sm text-muted-foreground'>
          <Trans>
            What you need to find this vault again. It has no secret words in
            it, so keep it with your recovery key.
          </Trans>
        </p>
        <RecoveryKit vaultId={vault.vault_id} name={name} />
        {vault.can_be_found === false && (
          <p className='text-sm text-muted-foreground'>
            <Trans>
              The recovery words alone can&apos;t find this vault yet, so you
              need the kit too.
            </Trans>{' '}
            {setup?.recovery.can_sign ? (
              <Trans>
                Sage takes care of that the next time you send something.
              </Trans>
            ) : (
              <Trans>
                If you add the recovery key, Sage takes care of that the next
                time you send something.
              </Trans>
            )}
          </p>
        )}
      </Panel>
      {canRecover && (
        <Panel title={<Trans>Lost your everyday key?</Trans>}>
          <p className='text-sm text-muted-foreground'>
            <Trans>
              Use your recovery key to choose a new one. It takes {wait}.
            </Trans>
          </p>
          <Button
            variant='outline'
            className='h-11 w-full sm:h-9 sm:w-auto'
            onClick={() => navigate('/keys/recover')}
          >
            <Trans>Recover This Vault</Trans>
          </Button>
        </Panel>
      )}
      {vault.former_keys.length > 0 && (
        <FormerKeys fingerprints={vault.former_keys} />
      )}
      {vault.offer_mode === 'coin_signed' && canUseVault(vault) && (
        <Alert>
          <Info className='h-4 w-4' />
          <AlertTitle>
            <Trans>Several offers at once need a different kind of key</Trans>
          </AlertTitle>
          <AlertDescription>
            <Trans>
              This vault was made by another app. Its key only works for one
              transaction at a time, so Sage sets coins aside for offers. A new
              everyday key from Sage doesn&apos;t have that limit.
            </Trans>
          </AlertDescription>
        </Alert>
      )}
      <TechnicalDetails vault={vault} setup={setup} />
      {isAdding && <AddVaultKeyDialog onClose={() => setIsAdding(false)} />}
    </>
  );
}

function KeyGroup({
  icon: Icon,
  title,
  description,
  group,
}: {
  icon: LucideIcon;
  title: ReactNode;
  description: ReactNode;
  group: VaultKeyGroup;
}) {
  const { addError } = useErrors();
  const [details, setDetails] = useState<{
    key: KeyInfo;
    names: string[];
  } | null>(null);
  const owned = group.keys.filter((key) => key.fingerprint !== null);
  const isSeveral = group.keys.length > 1;

  const show = async (fingerprint: number) => {
    try {
      const [{ key }, { wallets }] = await Promise.all([
        commands.getKey({ fingerprint }),
        commands.getWallets({}),
      ]);
      if (!key) return;
      const names = wallets
        .filter((wallet) => key.used_by.includes(wallet.fingerprint))
        .map((wallet) => wallet.name);
      setDetails({ key, names });
    } catch (error) {
      addError(toCustomError(error));
    }
  };

  return (
    <div className='flex items-start gap-3 rounded-lg border p-3'>
      <span className='flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-muted text-foreground'>
        <Icon className='h-4 w-4' aria-hidden='true' />
      </span>
      <div className='min-w-0 flex-1 space-y-2 text-sm'>
        <div>
          <div className='flex flex-wrap items-center gap-2 font-medium'>
            {title}
            {group.can_sign ? (
              <Badge variant='secondary'>
                <Trans>In Sage</Trans>
              </Badge>
            ) : (
              <Badge variant='outline'>
                <Trans>Not in Sage</Trans>
              </Badge>
            )}
          </div>
          <div className='text-muted-foreground'>{description}</div>
          {(isSeveral || group.keys[0]?.kind !== 'bls') && (
            <div className='text-muted-foreground'>{describeKeys(group)}</div>
          )}
        </div>
        {owned.map(({ key, fingerprint }) => {
          const name = shortKey(key);
          return (
            <div
              key={key}
              className='flex flex-wrap items-center justify-between gap-2'
            >
              {isSeveral && <span className='font-mono text-xs'>{name}</span>}
              <Button
                variant='outline'
                size='sm'
                aria-label={isSeveral ? t`Back up ${name}` : undefined}
                onClick={() => fingerprint !== null && show(fingerprint)}
              >
                <Trans>Back Up</Trans>
              </Button>
            </div>
          );
        })}
      </div>
      <KeyDetailsDialog
        keyInfo={details?.key ?? null}
        walletNames={details?.names ?? []}
        onClose={() => setDetails(null)}
      />
    </div>
  );
}

/** Keys that Sage still has, although nothing can bring them back into the vault. */
function FormerKeys({ fingerprints }: { fingerprints: number[] }) {
  const { refreshVault } = useVault();
  const { setWallet } = useWallet();
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const [deleting, setDeleting] = useState<number | null>(null);
  const [pending, setPending] = useState(false);

  const remove = async () => {
    if (deleting === null || !(await promptIfEnabled())) return;
    setPending(true);

    try {
      await commands.deleteKey({
        fingerprint: deleting,
        delete_vault_key: true,
      });
      const { wallet } = await commands.getWallet({});
      setWallet(wallet);
      await refreshVault();
      toast.success(t`Old key deleted`);
    } catch (error) {
      addError(toCustomError(error));
    } finally {
      setPending(false);
      setDeleting(null);
    }
  };

  return (
    <Panel title={<Trans>Old Keys</Trans>}>
      <p className='text-sm text-muted-foreground'>
        <Plural
          value={fingerprints.length}
          one='This vault no longer uses this key, but Sage still has it.'
          other='This vault no longer uses these keys, but Sage still has them.'
        />
      </p>
      {fingerprints.map((fingerprint) => (
        <div
          key={fingerprint}
          className='flex items-center justify-between gap-3 text-sm'
        >
          <span className='font-mono'>{fingerprint}</span>
          <Button
            variant='outline'
            size='sm'
            aria-label={t`Delete old key ${fingerprint}`}
            onClick={() => setDeleting(fingerprint)}
          >
            <Trans>Delete</Trans>
          </Button>
        </div>
      ))}
      <Dialog
        open={deleting !== null}
        onOpenChange={(open) => !open && !pending && setDeleting(null)}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              <Trans>Delete the old key?</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>
                This vault doesn&apos;t need it anymore. If you used the same
                words anywhere else, make sure that you have another copy.
              </Trans>
            </DialogDescription>
          </DialogHeader>
          <DialogFooter className='gap-2'>
            <Button
              variant='outline'
              disabled={pending}
              onClick={() => setDeleting(null)}
            >
              <Trans>Cancel</Trans>
            </Button>
            <LoadingButton
              variant='destructive'
              loading={pending}
              loadingText={t`Deleting`}
              onClick={remove}
            >
              <Trans>Delete</Trans>
            </LoadingButton>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </Panel>
  );
}

function TechnicalDetails({
  vault,
  setup,
}: {
  vault: VaultInfo;
  setup: VaultSetup | null;
}) {
  return (
    <Disclosure label={<Trans>Technical Details</Trans>}>
      <div className='space-y-3'>
        <DetailLine label={<Trans>Launcher ID</Trans>}>
          <span className='font-mono text-xs'>{vault.launcher_id}</span>
        </DetailLine>
        {setup && (
          <>
            <DetailLine label={<Trans>Everyday Key</Trans>}>
              <PublicKeys group={setup.everyday} />
            </DetailLine>
            <DetailLine label={<Trans>Recovery Key</Trans>}>
              <PublicKeys group={setup.recovery} />
            </DetailLine>
          </>
        )}
      </div>
    </Disclosure>
  );
}

function PublicKeys({ group }: { group: VaultKeyGroup }) {
  const { threshold } = group;
  const count = group.keys.length;

  return (
    <div className='space-y-2'>
      {count > 1 && (
        <Trans>
          {threshold} of {count} have to sign
        </Trans>
      )}
      {group.keys.map((key) => (
        <div key={key.key}>
          <div className='font-mono text-xs'>{key.key}</div>
          <div className='text-xs text-muted-foreground'>
            {describeKeyKind(key)}
          </div>
        </div>
      ))}
    </div>
  );
}
