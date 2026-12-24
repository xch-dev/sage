import { EmojiPicker } from '@/components/EmojiPicker';
import { WalletEmoji } from '@/components/WalletEmoji';
import { WalletKindBadge } from '@/components/WalletKindBadge';
import { MigrationDialog } from '@/components/dialogs/MigrationDialog';
import { ResyncDialog } from '@/components/dialogs/ResyncDialog';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { CopyButton } from '@/components/CopyButton';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { clearOwnedHandleRefreshTimes } from '@/lib/addressHandles';
import {
  DatabaseMigration,
  databaseMigration,
  toCustomError,
} from '@/lib/errors';
import { clearPendingOfferUploads } from '@/lib/pendingOfferUploads';
import {
  WalletAccess,
  vaultDetails,
  walletAccess,
  watchedAddresses,
} from '@/lib/walletKind';
import { useSortable } from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import { t } from '@lingui/core/macro';
import { Plural, Trans } from '@lingui/react/macro';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import {
  CopyIcon,
  EraserIcon,
  EyeIcon,
  LogInIcon,
  MoreVerticalIcon,
  PenIcon,
  RefreshCcw,
  TrashIcon,
} from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { toast } from 'react-toastify';
import { Spoiler } from 'spoiled';
import { useTheme } from 'theme-o-rama';
import { commands, KeyInfo, SecretKeyInfo, WalletInfo } from '../bindings';
import { CustomError } from '../contexts/ErrorContext';
import { useWallet } from '../contexts/WalletContext';
import { loginAndUpdateState, logoutAndUpdateState } from '../state';

interface WalletCardProps {
  draggable?: boolean;
  info: WalletInfo;
  /** The keychain entry of the wallet's key, `null` if it has none, or `undefined`
   *  while the keychain is loading. */
  keyInfo: KeyInfo | null | undefined;
  wallets: WalletInfo[];
  setWallets: (wallets: WalletInfo[]) => void;
}

export function WalletCard({
  draggable,
  info,
  keyInfo,
  wallets,
  setWallets,
}: WalletCardProps) {
  const navigate = useNavigate();
  const { addError } = useErrors();
  const { setWallet } = useWallet();
  const { promptIfEnabled } = useBiometric();

  const [isDeleteOpen, setIsDeleteOpen] = useState(false);
  const [deleteKeys, setDeleteKeys] = useState(true);
  const deleteKeysId = useId();
  const cancelDelete = useRef<HTMLButtonElement>(null);
  const [isDetailsOpen, setIsDetailsOpen] = useState(false);
  const [secrets, setSecrets] = useState<SecretKeyInfo | null>(null);
  const [isRenameOpen, setIsRenameOpen] = useState(false);
  const [newName, setNewName] = useState('');
  const [isResyncOpen, setIsResyncOpen] = useState(false);
  const [isMigrationDialogOpen, setIsMigrationDialogOpen] = useState(false);
  const [migration, setMigration] = useState<DatabaseMigration>('wallet');
  const { currentTheme } = useTheme();

  const [deleting, setDeleting] = useState(false);
  const isVault = vaultDetails(info) !== null;

  const deleteSelf = async () => {
    if (deleting) return;
    setDeleting(true);
    try {
      if (!(await promptIfEnabled())) return;
      await commands.deleteWallet({
        fingerprint: info.fingerprint,
        delete_keys: deleteKeys,
      });
      setWallets(
        wallets.filter((wallet) => wallet.fingerprint !== info.fingerprint),
      );
      let cleanupFailed = false;
      for (const clear of [
        clearPendingOfferUploads,
        clearOwnedHandleRefreshTimes,
      ]) {
        try {
          clear(info.fingerprint);
        } catch {
          cleanupFailed = true;
        }
      }
      if (cleanupFailed) {
        toast.warning(
          t`Wallet deleted, but some local offer or handle data could not be cleared.`,
        );
        return;
      }
      toast.success(t`Wallet deleted from this device`);
    } catch (error) {
      addError(toCustomError(error));
    } finally {
      setDeleting(false);
      setIsDeleteOpen(false);
    }
  };

  const renameSelf = () => {
    if (!newName) return;

    commands
      .renameWallet({ fingerprint: info.fingerprint, name: newName })
      .then(() =>
        setWallets(
          wallets.map((wallet) =>
            wallet.fingerprint === info.fingerprint
              ? { ...wallet, name: newName }
              : wallet,
          ),
        ),
      )
      .catch(addError)
      .finally(() => setIsRenameOpen(false));

    setNewName('');
  };

  const updateEmoji = (emoji: string | null) => {
    commands
      .setWalletEmoji({ fingerprint: info.fingerprint, emoji })
      .then(() =>
        setWallets(
          wallets.map((wallet) =>
            wallet.fingerprint === info.fingerprint
              ? { ...wallet, emoji }
              : wallet,
          ),
        ),
      )
      .catch(addError);
  };

  const copyAddress = async () => {
    try {
      await commands.login({ fingerprint: info.fingerprint });
      const sync = await commands.getSyncStatus({});

      if (sync?.receive_address) {
        await writeText(sync.receive_address);
        toast.success(t`Address copied to clipboard`);
      } else {
        toast.error(t`No address found`);
      }
    } catch {
      toast.error(t`Failed to copy address to clipboard`);
    } finally {
      try {
        await commands.logout({});
      } catch (error) {
        console.error(error);
      }
    }
  };

  // After a database is reset, logging in is retried once. If it still can't
  // be migrated, resetting again wouldn't help, so the error is shown instead.
  const loginSelf = async (afterReset = false) => {
    try {
      await loginAndUpdateState(info.fingerprint);

      const data = await commands.getWallet({});
      setWallet(data.wallet);
      navigate('/wallet');
    } catch (error: unknown) {
      const failedMigration = databaseMigration(error);

      if (failedMigration && !afterReset) {
        setMigration(failedMigration);
        setIsMigrationDialogOpen(true);
      } else {
        addError(error as CustomError);
      }
    }
  };

  useEffect(() => {
    (async () => {
      // A vault's keys are shown on their own.
      if (!isDetailsOpen || isVault || !(await promptIfEnabled())) {
        setSecrets(null);
        return;
      }

      commands
        .getSecretKey({ fingerprint: info.fingerprint })
        .then((data) => data.secrets !== null && setSecrets(data.secrets))
        .catch(addError);
    })();
  }, [isDetailsOpen, isVault, info.fingerprint, addError, promptIfEnabled]);

  const values = useSortable({
    id: draggable ? info.fingerprint : 'not-draggable',
  });

  let style: React.CSSProperties = {
    transform: CSS.Transform.toString(values.transform),
    transition: values.transition,
    opacity: values.isDragging ? 0 : 1,
  };

  if (!draggable) {
    values.listeners = {};
    style = {};
  }

  const { name, fingerprint } = info;
  const networkId = info.network_id;
  const watched = watchedAddresses(info);
  const vault = vaultDetails(info);
  // A vault's keys are separate entries in the keychain.
  const hasKeys = vault ? vault.keys.length > 0 : !!keyInfo;
  // A vault can use the same key as this wallet, or one that's derived from it.
  const usesVaultKey =
    !vault && !!keyInfo?.used_by.some((other) => other !== info.fingerprint);
  const access = walletAccess(info, keyInfo);

  return (
    <>
      <Card
        ref={values.setNodeRef}
        {...values.listeners}
        style={style}
        className='relative flex items-center gap-3 border p-4 transition-colors has-[[data-open-wallet]:hover]:border-foreground/60 has-[[data-open-wallet]:focus-visible]:ring-2 has-[[data-open-wallet]:focus-visible]:ring-ring'
      >
        <EmojiPicker value={info.emoji} onChange={updateEmoji}>
          <button
            type='button'
            className='relative z-10 shrink-0 rounded-md transition-opacity hover:opacity-80 focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring'
            title={t`Change emoji`}
            aria-label={t`Change emoji for ${name}`}
          >
            <WalletEmoji emoji={info.emoji} className='text-3xl' />
          </button>
        </EmojiPicker>
        <div className='min-w-0 flex-1 space-y-1'>
          {/* The badge goes below a name that needs the space, such as with large text. */}
          <div className='flex flex-wrap items-center gap-x-2 gap-y-1'>
            {/* Covers the whole card, under the emoji and menu buttons. */}
            <button
              type='button'
              data-open-wallet
              onClick={() => loginSelf()}
              title={name}
              className='max-w-full truncate text-left font-heading font-semibold outline-hidden after:absolute after:inset-0'
            >
              {name}
            </button>
            <WalletKindBadge access={access} />
          </div>
          <div className='min-h-5 text-sm text-muted-foreground'>
            <WalletHint access={access} addressCount={watched?.length ?? 0} />
          </div>
        </div>
        <DropdownMenu>
          <DropdownMenuTrigger asChild className='relative z-10 -mr-2'>
            <Button
              variant='ghost'
              size='icon'
              aria-label={t`Wallet options for ${name}`}
            >
              <MoreVerticalIcon className='h-5 w-5' aria-hidden='true' />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align='end' data-no-dnd>
            <DropdownMenuGroup>
              <DropdownMenuItem
                className='cursor-pointer'
                onClick={() => loginSelf()}
              >
                <LogInIcon className='mr-2 h-4 w-4' />
                <span>
                  <Trans>Login</Trans>
                </span>
              </DropdownMenuItem>
              <DropdownMenuItem
                className='cursor-pointer'
                onClick={copyAddress}
              >
                <CopyIcon className='mr-2 h-4 w-4' />
                <span>
                  <Trans>Copy Address</Trans>
                </span>
              </DropdownMenuItem>
              <DropdownMenuItem
                className='cursor-pointer'
                onClick={() => setIsDetailsOpen(true)}
              >
                <EyeIcon className='mr-2 h-4 w-4' />
                <span>
                  <Trans>Details</Trans>
                </span>
              </DropdownMenuItem>
              <DropdownMenuItem
                className='cursor-pointer'
                onClick={() => setIsRenameOpen(true)}
              >
                <PenIcon className='mr-2 h-4 w-4' />
                <span>
                  <Trans>Rename</Trans>
                </span>
              </DropdownMenuItem>
              {info.emoji && (
                <DropdownMenuItem
                  className='cursor-pointer'
                  onClick={() => updateEmoji(null)}
                >
                  <EraserIcon className='mr-2 h-4 w-4' />
                  <span>
                    <Trans>Remove Emoji</Trans>
                  </span>
                </DropdownMenuItem>
              )}
              <DropdownMenuItem
                className='cursor-pointer text-red-600 focus:text-red-500'
                onClick={() => setIsResyncOpen(true)}
              >
                <RefreshCcw className='mr-2 h-4 w-4' />
                <span>
                  <Trans>Resync ({networkId})</Trans>
                </span>
              </DropdownMenuItem>
              <DropdownMenuItem
                className='cursor-pointer text-red-600 focus:text-red-500'
                onClick={() => {
                  // Without its keys, a vault can only be used with their backups, and they
                  // can't be shown again after this, so removing them is a separate choice.
                  setDeleteKeys(vault === null);
                  setIsDeleteOpen(true);
                }}
              >
                <TrashIcon className='mr-2 h-4 w-4' />
                <span>
                  <Trans>Delete Wallet</Trans>
                </span>
              </DropdownMenuItem>
            </DropdownMenuGroup>
          </DropdownMenuContent>
        </DropdownMenu>
      </Card>

      <ResyncDialog
        open={isResyncOpen}
        setOpen={setIsResyncOpen}
        networkId={networkId}
        submit={async (options) => {
          await commands.resync({
            fingerprint: info.fingerprint,
            ...options,
          });
        }}
      />

      <Dialog
        open={isDeleteOpen}
        onOpenChange={(open) => !open && !deleting && setIsDeleteOpen(false)}
      >
        <DialogContent
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            cancelDelete.current?.focus({ preventScroll: true });
          }}
        >
          <DialogHeader>
            <DialogTitle>
              <Trans>Delete Wallet</Trans>
            </DialogTitle>
            <DialogDescription className='wrap-anywhere'>
              <Trans>
                Permanently delete {name} ({fingerprint}) and its local wallet
                databases for all networks from this device? This cannot be
                undone. Shared contacts and backups remain. Deletion does not
                change blockchain records or unlock funds.
              </Trans>{' '}
              {watched ? (
                <Trans>You can watch these addresses again later.</Trans>
              ) : vault ? (
                <Trans>
                  This doesn&apos;t close the vault. To add it again, keep its
                  vault ID or recovery kit.
                </Trans>
              ) : (
                <Trans>
                  Back up your mnemonic phrase or private key first. Without a
                  backup, you may permanently lose access to your funds.
                </Trans>
              )}
            </DialogDescription>
          </DialogHeader>
          {vault && (
            <div className='flex items-center gap-2'>
              <span className='min-w-0 flex-1 font-mono text-xs break-all'>
                {vault.vault_id}
              </span>
              <CopyButton
                value={vault.vault_id}
                className='shrink-0'
                aria-label={t`Copy Vault ID`}
              />
            </div>
          )}
          {hasKeys && (
            <div className='flex flex-col gap-1'>
              <div className='flex items-center gap-2'>
                <Switch
                  id={deleteKeysId}
                  checked={deleteKeys}
                  disabled={deleting}
                  onCheckedChange={setDeleteKeys}
                />
                <Label htmlFor={deleteKeysId}>
                  <Trans>Also remove its keys from the keychain</Trans>
                </Label>
              </div>
              {!deleteKeys && (
                <p className='text-sm text-muted-foreground'>
                  <Trans>
                    Its keys will stay on this device. Manage them in Settings
                    under Security.
                  </Trans>
                </p>
              )}
              {usesVaultKey && deleteKeys && (
                <p className='text-sm text-muted-foreground'>
                  <Trans>A key that a vault uses too is kept.</Trans>
                </p>
              )}
              {vault && deleteKeys && (
                <p className='text-sm text-destructive'>
                  <Trans>
                    Sage&apos;s copies of the vault&apos;s keys will be removed,
                    unless another wallet uses them. That includes the recovery
                    words, if Sage has them. Without a backup of its everyday or
                    recovery key, nobody can get back into the vault.
                  </Trans>
                </p>
              )}
            </div>
          )}
          <DialogFooter>
            <Button
              variant='outline'
              ref={cancelDelete}
              disabled={deleting}
              onClick={() => setIsDeleteOpen(false)}
            >
              <Trans>Cancel</Trans>
            </Button>
            <Button
              variant='destructive'
              onClick={deleteSelf}
              disabled={deleting || (!watched && !vault && !keyInfo)}
            >
              <Trans>Delete Wallet</Trans>
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog
        open={isRenameOpen}
        onOpenChange={(open) => !open && setIsRenameOpen(false)}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              <Trans>Rename Wallet</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>Enter the new display name for this wallet.</Trans>
            </DialogDescription>
          </DialogHeader>
          <div className='grid w-full items-center gap-4'>
            <div className='flex flex-col space-y-1.5'>
              <Label htmlFor='name'>
                <Trans>Wallet Name</Trans>
              </Label>
              <Input
                id='name'
                placeholder={t`Name of your wallet`}
                value={newName}
                onChange={(event) => setNewName(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter') {
                    event.preventDefault();
                    renameSelf();
                  }
                }}
              />
            </div>
          </div>

          <DialogFooter className='gap-2'>
            <Button
              variant='outline'
              onClick={() => {
                setIsRenameOpen(false);
                setNewName('');
              }}
            >
              <Trans>Cancel</Trans>
            </Button>
            <Button onClick={renameSelf} disabled={!newName}>
              <Trans>Rename</Trans>
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog
        open={isDetailsOpen}
        onOpenChange={(open) => !open && setIsDetailsOpen(false)}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              <Trans>Wallet Details</Trans>
            </DialogTitle>
          </DialogHeader>
          <div className='space-y-4'>
            <div>
              <h3 className='font-semibold'>
                <Trans>Fingerprint</Trans>
              </h3>
              <p className='text-sm text-muted-foreground'>{fingerprint}</p>
            </div>
            <div>
              <h3 className='font-semibold'>
                <Trans>Network</Trans>
              </h3>
              <p className='break-all text-sm text-muted-foreground'>
                {networkId}
              </p>
            </div>
            {vault && (
              <div>
                <h3 className='font-semibold'>
                  <Trans>Vault ID</Trans>
                </h3>
                <p className='break-all text-sm text-muted-foreground'>
                  {vault.vault_id}
                </p>
              </div>
            )}
            {keyInfo && (
              <div>
                <h3 className='font-semibold'>
                  <Trans>Public Key</Trans>
                </h3>
                <p className='break-all text-sm text-muted-foreground'>
                  {keyInfo.public_key}
                </p>
              </div>
            )}
            {watched && (
              <div>
                <h3 className='font-semibold'>
                  <Trans>Watched Addresses</Trans>
                </h3>
                {watched.map((address) => (
                  <p
                    key={address}
                    className='break-all text-sm text-muted-foreground'
                  >
                    {address}
                  </p>
                ))}
              </div>
            )}
            {secrets && (
              <>
                <div>
                  <h3 className='font-semibold'>
                    <Trans>Secret Key</Trans>
                  </h3>
                  <p className='break-all text-sm text-muted-foreground'>
                    <Spoiler
                      className='block'
                      forceFallback
                      theme={currentTheme?.mostLike ?? 'light'}
                    >
                      {secrets.secret_key}
                    </Spoiler>
                  </p>
                </div>
                {secrets.mnemonic && (
                  <div>
                    <h3 className='font-semibold'>
                      <Trans>Mnemonic</Trans>
                    </h3>
                    <p className='wrap-break-word text-sm text-muted-foreground'>
                      <Spoiler
                        className='block'
                        forceFallback
                        theme={currentTheme?.mostLike ?? 'light'}
                      >
                        {secrets.mnemonic}
                      </Spoiler>
                    </p>
                  </div>
                )}
              </>
            )}
          </div>
          <DialogFooter>
            <Button onClick={() => setIsDetailsOpen(false)}>
              <Trans>Done</Trans>
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <MigrationDialog
        open={isMigrationDialogOpen}
        shared={migration === 'shared'}
        onOpenChange={(open) => !open && setIsMigrationDialogOpen(false)}
        onCancel={async () => {
          setIsMigrationDialogOpen(false);
          try {
            await logoutAndUpdateState();
          } catch (error) {
            console.error('Error during logout:', error);
          }
        }}
        onConfirm={async () => {
          setIsMigrationDialogOpen(false);
          await logoutAndUpdateState();
          await commands.deleteDatabase({
            fingerprint: info.fingerprint,
            network: info.network_id,
            shared: migration === 'shared',
          });
          await loginSelf(true);
        }}
      />
    </>
  );
}

/** Where a wallet's keys are, or how much it watches. */
function WalletHint({
  access,
  addressCount,
}: {
  access: WalletAccess | null;
  addressCount: number;
}) {
  switch (access) {
    case 'signing':
    case 'vault':
      return <Trans>Keys on this device</Trans>;
    case 'cold':
    case 'view_only_vault':
      return <Trans>Keys kept elsewhere</Trans>;
    case 'watch':
      return (
        <Plural value={addressCount} one='# address' other='# addresses' />
      );
    // The key is still loading.
    case null:
      return null;
  }
}
