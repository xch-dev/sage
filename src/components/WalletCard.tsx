import { EmojiPicker } from '@/components/EmojiPicker';
import { MigrationDialog } from '@/components/dialogs/MigrationDialog';
import { ResyncDialog } from '@/components/dialogs/ResyncDialog';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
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
import { watchedAddresses } from '@/lib/walletKind';
import { useSortable } from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import {
  CopyIcon,
  EraserIcon,
  EyeIcon,
  FlameIcon,
  LogInIcon,
  MoreVerticalIcon,
  PenIcon,
  RefreshCcw,
  SnowflakeIcon,
  TrashIcon,
  WalletIcon,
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
  const [isEmojiPickerOpen, setIsEmojiPickerOpen] = useState(false);
  const { currentTheme } = useTheme();

  const [deleting, setDeleting] = useState(false);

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
      if (!isDetailsOpen || !(await promptIfEnabled())) {
        setSecrets(null);
        return;
      }

      commands
        .getSecretKey({ fingerprint: info.fingerprint })
        .then((data) => data.secrets !== null && setSecrets(data.secrets))
        .catch(addError);
    })();
  }, [isDetailsOpen, info.fingerprint, addError, promptIfEnabled]);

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

  return (
    <>
      <Card
        ref={values.setNodeRef}
        {...values.listeners}
        {...values.attributes}
        style={style}
        onClick={() => loginSelf()}
        className='cursor-pointer'
      >
        <CardHeader className='flex flex-row items-center justify-between p-5 pt-4 pb-2'>
          <div className='flex items-center gap-3'>
            <EmojiPicker
              value={info.emoji}
              onChange={updateEmoji}
              open={isEmojiPickerOpen}
              onOpenChange={setIsEmojiPickerOpen}
            >
              <div
                className='cursor-pointer hover:opacity-80 transition-opacity'
                onClick={(e) => {
                  e.stopPropagation();
                }}
                title='Click to change emoji'
              >
                {info.emoji ? (
                  <span
                    className='text-3xl'
                    role='img'
                    aria-label='Wallet emoji'
                  >
                    {info.emoji}
                  </span>
                ) : (
                  <div className='w-8 h-8 rounded-full bg-muted flex items-center justify-center'>
                    <WalletIcon className='h-4 w-4 text-muted-foreground' />
                  </div>
                )}
              </div>
            </EmojiPicker>
            <CardTitle className='text-2xl'>{info.name}</CardTitle>
          </div>
          <DropdownMenu>
            <DropdownMenuTrigger asChild className='-mr-2.5'>
              <Button
                variant='ghost'
                size='icon'
                aria-label={t`Wallet options for ${name}`}
                onClick={(event) => event.stopPropagation()}
              >
                <MoreVerticalIcon className='h-5 w-5' />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align='end' data-no-dnd>
              <DropdownMenuGroup>
                <DropdownMenuItem
                  className='cursor-pointer'
                  onClick={(e) => {
                    loginSelf();
                    e.stopPropagation();
                  }}
                >
                  <LogInIcon className='mr-2 h-4 w-4' />
                  <span>
                    <Trans>Login</Trans>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem
                  className='cursor-pointer'
                  onClick={async (e) => {
                    e.stopPropagation();
                    await copyAddress();
                  }}
                >
                  <CopyIcon className='mr-2 h-4 w-4' />
                  <span>
                    <Trans>Copy Address</Trans>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem
                  className='cursor-pointer'
                  onClick={(e) => {
                    setIsDetailsOpen(true);
                    e.stopPropagation();
                  }}
                >
                  <EyeIcon className='mr-2 h-4 w-4' />
                  <span>
                    <Trans>Details</Trans>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem
                  className='cursor-pointer'
                  onClick={(e) => {
                    setIsRenameOpen(true);
                    e.stopPropagation();
                  }}
                >
                  <PenIcon className='mr-2 h-4 w-4' />
                  <span>
                    <Trans>Rename</Trans>
                  </span>
                </DropdownMenuItem>
                {info.emoji && (
                  <DropdownMenuItem
                    className='cursor-pointer'
                    onClick={(e) => {
                      updateEmoji(null);
                      e.stopPropagation();
                    }}
                  >
                    <EraserIcon className='mr-2 h-4 w-4' />
                    <span>
                      <Trans>Remove Emoji</Trans>
                    </span>
                  </DropdownMenuItem>
                )}
                <DropdownMenuItem
                  className='cursor-pointer text-red-600 focus:text-red-500'
                  onClick={(e) => {
                    setIsResyncOpen(true);
                    e.stopPropagation();
                  }}
                >
                  <RefreshCcw className='mr-2 h-4 w-4' />
                  <span>
                    <Trans>Resync ({networkId})</Trans>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem
                  className='cursor-pointer text-red-600 focus:text-red-500'
                  onClick={(e) => {
                    setDeleteKeys(true);
                    setIsDeleteOpen(true);
                    e.stopPropagation();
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
        </CardHeader>
        <CardContent className='p-0 px-5 pb-5'>
          <div className='flex items-center justify-between'>
            <span className='text-muted-foreground'>{info.fingerprint}</span>
            {watched ? (
              <div className='inline-flex gap-1 items-center rounded-full px-3 py-1.5 text-xs bg-muted'>
                <EyeIcon className='h-4 w-4' />
                <span>
                  <Trans>Watch</Trans>
                </span>
              </div>
            ) : keyInfo === undefined ? null : keyInfo?.has_secrets ? (
              <div className='inline-flex gap-1 items-center rounded-full px-3 py-1.5 text-xs bg-muted'>
                <FlameIcon className='h-4 w-4' />
                <span>
                  <Trans>Hot</Trans>
                </span>
              </div>
            ) : (
              <div className='inline-flex gap-1 items-center rounded-full px-3 py-1.5 text-xs bg-muted'>
                <SnowflakeIcon className='h-4 w-4' />
                <span>
                  <Trans>Cold</Trans>
                </span>
              </div>
            )}
          </div>
        </CardContent>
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
              ) : (
                <Trans>
                  Back up your mnemonic phrase or private key first. Without a
                  backup, you may permanently lose access to your funds.
                </Trans>
              )}
            </DialogDescription>
          </DialogHeader>
          {keyInfo && (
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
              disabled={deleting || (!watched && !keyInfo)}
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
                <Trans>Network</Trans>
              </h3>
              <p className='break-all text-sm text-muted-foreground'>
                {networkId}
              </p>
            </div>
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
