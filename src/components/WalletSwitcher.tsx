import { commands, WalletInfo } from '@/bindings';
import { MigrationDialog } from '@/components/dialogs/MigrationDialog';
import { Button } from '@/components/ui/button';
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from '@/components/ui/command';
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from '@/components/ui/popover';
import { Separator } from '@/components/ui/separator';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { WalletEmoji } from '@/components/WalletEmoji';
import { WalletKindBadge } from '@/components/WalletKindBadge';
import { CustomError } from '@/contexts/ErrorContext';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { useKeys } from '@/hooks/useKeys';
import { useLogout } from '@/hooks/useLogout';
import iconDark from '@/icon-dark.png';
import iconLight from '@/icon-light.png';
import { DatabaseMigration, databaseMigration } from '@/lib/errors';
import { walletAccess } from '@/lib/walletKind';
import { clearState, loginAndUpdateState, logoutAndUpdateState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { platform } from '@tauri-apps/plugin-os';
import { Check, ChevronDown, Plus } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useTheme } from 'theme-o-rama';

interface WalletSwitcherProps {
  isCollapsed?: boolean;
  wallet?: WalletInfo;
}

export function WalletSwitcher({ isCollapsed, wallet }: WalletSwitcherProps) {
  const navigate = useNavigate();
  const showAllWallets = useLogout();
  const addWallet = useLogout('/add');
  const { currentTheme } = useTheme();
  const { setWallet, setIsSwitching, isSwitching } = useWallet();
  const { addError } = useErrors();
  const [isOpen, setIsOpen] = useState(false);
  const [isMigrationDialogOpen, setIsMigrationDialogOpen] = useState(false);
  const [migrationWallet, setMigrationWallet] = useState<WalletInfo | null>(
    null,
  );
  const [migration, setMigration] = useState<DatabaseMigration>('wallet');
  const name = wallet?.name ?? t`Wallet`;

  // After a database is reset, the switch is retried once. If it still can't
  // be migrated, resetting again wouldn't help, so the error is shown instead.
  const handleSwitchWallet = async (target: WalletInfo, afterReset = false) => {
    if (isSwitching) {
      return;
    }

    try {
      setIsSwitching(true);
      setWallet(null);
      clearState();

      await new Promise((resolve) => setTimeout(resolve, 300));

      await loginAndUpdateState(target.fingerprint);
      const data = await commands.getWallet({});

      setWallet(data.wallet);

      await new Promise((resolve) => setTimeout(resolve, 50));

      setIsSwitching(false);
      navigate('/wallet');
    } catch (error: unknown) {
      setIsSwitching(false);

      const failedMigration = databaseMigration(error);

      // Always logout cleanly first to prevent auth error cascade
      try {
        await logoutAndUpdateState();
      } catch (logoutError) {
        console.error('Error during logout:', logoutError);
      }

      if (failedMigration !== null && !afterReset) {
        // Show migration dialog - don't navigate yet
        setMigrationWallet(target);
        setMigration(failedMigration);
        setIsMigrationDialogOpen(true);
      } else {
        // Navigate to login and show error
        navigate('/');
        addError(error as CustomError);
      }
    }
  };

  const select = (target: WalletInfo) => {
    setIsOpen(false);

    if (target.fingerprint === wallet?.fingerprint) {
      navigate('/wallet');
    } else {
      handleSwitchWallet(target);
    }
  };

  const trigger = (
    <PopoverTrigger asChild>
      <button
        type='button'
        disabled={!wallet}
        className={`flex min-w-0 items-center gap-2 rounded-md font-heading font-semibold focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${isCollapsed ? '' : 'flex-1'}`}
        title={isCollapsed ? undefined : name}
        aria-label={t`Switch wallet. ${name} is open.`}
      >
        {wallet?.emoji ? (
          <WalletEmoji emoji={wallet.emoji} />
        ) : (
          <img
            src={currentTheme?.mostLike === 'light' ? iconDark : iconLight}
            className='h-6 w-6 shrink-0'
            alt=''
          />
        )}
        {!isCollapsed && (
          <>
            <span className='truncate text-lg'>{name}</span>
            <ChevronDown
              className={`h-4 w-4 shrink-0 text-muted-foreground transition-transform duration-200 ${isOpen ? 'rotate-180' : ''}`}
              aria-hidden='true'
            />
          </>
        )}
      </button>
    </PopoverTrigger>
  );

  return (
    <>
      {/* Modal, so the search field can take focus from inside the phone menu. */}
      <Popover open={isOpen} onOpenChange={setIsOpen} modal>
        {isCollapsed ? (
          <Tooltip open={isOpen ? false : undefined}>
            <TooltipTrigger asChild>{trigger}</TooltipTrigger>
            <TooltipContent side='right'>{name}</TooltipContent>
          </Tooltip>
        ) : (
          trigger
        )}
        <WalletSwitcherContent
          current={wallet}
          side={isCollapsed ? 'right' : 'bottom'}
          onSelect={select}
          onAdd={() => {
            setIsOpen(false);
            addWallet();
          }}
          onShowAll={() => {
            setIsOpen(false);
            showAllWallets();
          }}
        />
      </Popover>

      <MigrationDialog
        open={isMigrationDialogOpen}
        shared={migration === 'shared'}
        onOpenChange={(open) => {
          if (!open) {
            setIsMigrationDialogOpen(false);
            setMigrationWallet(null);
            navigate('/');
          }
        }}
        onCancel={() => {
          setIsMigrationDialogOpen(false);
          setMigrationWallet(null);
          navigate('/');
        }}
        onConfirm={async () => {
          if (!migrationWallet) return;
          setIsMigrationDialogOpen(false);
          try {
            await commands.deleteDatabase({
              fingerprint: migrationWallet.fingerprint,
              network: migrationWallet.network_id,
              shared: migration === 'shared',
            });
            setMigrationWallet(null);
            // Retry the wallet switch
            await handleSwitchWallet(migrationWallet, true);
          } catch (error) {
            setMigrationWallet(null);
            addError(error as CustomError);
            navigate('/');
          }
        }}
      />
    </>
  );
}

interface WalletSwitcherContentProps {
  current: WalletInfo | undefined;
  side: 'right' | 'bottom';
  onSelect: (wallet: WalletInfo) => void;
  onAdd: () => void;
  onShowAll: () => void;
}

function WalletSwitcherContent({ side, ...props }: WalletSwitcherContentProps) {
  const contentRef = useRef<HTMLDivElement>(null);
  const isMobile = platform() === 'ios' || platform() === 'android';

  return (
    <PopoverContent
      ref={contentRef}
      align='start'
      side={side}
      aria-label={t`Switch wallet`}
      className='surface-solid w-[300px] max-w-[calc(100vw-1rem)] p-2'
      onOpenAutoFocus={(event) => {
        // Focusing the search field would cover half the screen with the keyboard.
        if (!isMobile) return;
        event.preventDefault();
        contentRef.current?.focus();
      }}
    >
      <WalletSwitcherList {...props} />
    </PopoverContent>
  );
}

/** Only mounted while the switcher is open, so the wallets are up to date each time. */
function WalletSwitcherList({
  current,
  onSelect,
  onAdd,
  onShowAll,
}: Omit<WalletSwitcherContentProps, 'side'>) {
  const { addError } = useErrors();
  const keys = useKeys();
  const [wallets, setWallets] = useState<WalletInfo[] | null>(null);

  useEffect(() => {
    commands
      .getWallets({})
      .then((data) => setWallets(data.wallets))
      .catch(addError);
  }, [addError]);

  return (
    <>
      <Command
        className='h-auto bg-transparent'
        // Matches any part of the name, rather than cmdk's scattered letters.
        filter={(_value, search, keywords) =>
          keywords?.some((keyword) =>
            keyword.toLowerCase().includes(search.trim().toLowerCase()),
          )
            ? 1
            : 0
        }
      >
        <CommandInput
          placeholder={t`Find a wallet`}
          aria-label={t`Find a wallet`}
        />
        <CommandList className='max-h-[min(50vh,24rem)]'>
          {wallets !== null && (
            <CommandEmpty>
              <Trans>No wallets found</Trans>
            </CommandEmpty>
          )}
          <CommandGroup className='px-0'>
            {wallets?.map((wallet) => {
              const isCurrent = wallet.fingerprint === current?.fingerprint;

              return (
                <CommandItem
                  key={wallet.fingerprint}
                  value={wallet.fingerprint.toString()}
                  keywords={[wallet.name, wallet.fingerprint.toString()]}
                  onSelect={() => onSelect(wallet)}
                  aria-current={isCurrent}
                  title={wallet.name}
                  className='min-h-10 cursor-pointer gap-2.5'
                >
                  <WalletEmoji emoji={wallet.emoji} className='text-lg' />
                  <span className='min-w-0 flex-1 truncate font-medium'>
                    {wallet.name}
                  </span>
                  <WalletKindBadge
                    access={walletAccess(
                      wallet,
                      keys === null
                        ? undefined
                        : (keys.get(wallet.fingerprint) ?? null),
                    )}
                  />
                  {isCurrent && (
                    <>
                      <Check
                        className='h-4 w-4 shrink-0 text-primary'
                        aria-hidden='true'
                      />
                      <span className='sr-only'>
                        <Trans>Open now</Trans>
                      </span>
                    </>
                  )}
                </CommandItem>
              );
            })}
          </CommandGroup>
        </CommandList>
      </Command>
      <Separator className='my-2' />
      <div className='grid grid-cols-2 gap-1'>
        <Button
          variant='ghost'
          size='sm'
          className='h-auto min-h-9 whitespace-normal'
          onClick={onAdd}
        >
          <Plus className='mr-1.5 h-4 w-4 shrink-0' aria-hidden='true' />
          <Trans>Add wallet</Trans>
        </Button>
        <Button
          variant='ghost'
          size='sm'
          className='h-auto min-h-9 whitespace-normal'
          onClick={onShowAll}
        >
          <Trans>All wallets</Trans>
        </Button>
      </div>
    </>
  );
}
