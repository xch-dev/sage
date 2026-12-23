import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { useWallet } from '@/contexts/WalletContext';
import { useUpdates } from '@/contexts/UpdateContext';
import { useLogout } from '@/hooks/useLogout';
import { usePeers } from '@/hooks/usePeers';
import { offersEnabled, optionsEnabled } from '@/lib/features';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Plural, Trans } from '@lingui/react/macro';
import { platform } from '@tauri-apps/plugin-os';
import {
  ArrowDownUp,
  CircleArrowUp,
  Blocks,
  BookUser,
  Cog,
  FilePenLine,
  Handshake,
  Images,
  KeyRound,
  LogOut,
  MonitorCheck,
  MonitorCog,
  SquareUserRound,
  WalletIcon,
} from 'lucide-react';
import { NavLink } from './NavLink';
import { Separator } from './ui/separator';

interface NavProps {
  isCollapsed?: boolean;
}

export function TopNav({ isCollapsed }: NavProps) {
  const className = isCollapsed ? 'h-5 w-5' : 'h-4 w-4';
  const { isVault } = useWallet();

  const isIos = platform() === 'ios';
  const isMobile = platform() === 'android' || isIos;

  return (
    <nav
      className={`grid font-medium font-body ${isCollapsed ? 'gap-1' : ''}`}
      role='navigation'
      aria-label={t`Main navigation`}
    >
      <Separator className='mb-3' role='presentation' />

      <NavLink
        url={'/wallet'}
        isCollapsed={isCollapsed}
        message={<Trans>Wallet</Trans>}
        ariaCurrent='page'
      >
        <WalletIcon className={className} aria-hidden='true' />
      </NavLink>

      <NavLink
        url={'/nfts'}
        isCollapsed={isCollapsed}
        message={<Trans>NFTs</Trans>}
      >
        <Images className={className} />
      </NavLink>

      <NavLink
        url={'/dids'}
        isCollapsed={isCollapsed}
        message={<Trans>Profiles</Trans>}
      >
        <SquareUserRound className={className} aria-hidden='true' />
      </NavLink>

      {optionsEnabled && (
        <NavLink
          url={'/options'}
          isCollapsed={isCollapsed}
          message={<Trans>Options</Trans>}
        >
          <FilePenLine className={className} aria-hidden='true' />
        </NavLink>
      )}

      {offersEnabled && (
        <NavLink
          url={'/offers'}
          isCollapsed={isCollapsed}
          message={<Trans>Offers</Trans>}
        >
          <Handshake className={className} aria-hidden='true' />
        </NavLink>
      )}

      <NavLink
        url={'/addresses'}
        isCollapsed={isCollapsed}
        message={<Trans>Addresses</Trans>}
      >
        <BookUser className={className} aria-hidden='true' />
      </NavLink>
      <NavLink
        url={'/transactions'}
        isCollapsed={isCollapsed}
        message={<Trans>Transactions</Trans>}
      >
        <ArrowDownUp className={className} />
      </NavLink>
      {isVault && (
        <NavLink
          url={'/keys'}
          isCollapsed={isCollapsed}
          message={<Trans>Keys &amp; Recovery</Trans>}
        >
          <KeyRound className={className} aria-hidden='true' />
        </NavLink>
      )}
      {!isMobile && (
        <NavLink
          url={'/apps'}
          isCollapsed={isCollapsed}
          message={<Trans>Apps</Trans>}
        >
          <Blocks className={className} aria-hidden='true' />
        </NavLink>
      )}
    </nav>
  );
}

export function BottomNav({ isCollapsed }: NavProps) {
  const logout = useLogout();
  const { update, openRelease } = useUpdates();
  const updateVersion = update?.version ?? '';

  const { peers } = usePeers();
  const peerCount = peers?.length || 0;

  const walletState = useWalletState();
  const syncedCoins = walletState.sync.synced_coins;
  const totalCoins = walletState.sync.total_coins;
  const checkedFiles = walletState.sync.checked_files;
  const totalFiles = walletState.sync.total_files;

  const coinsSynced =
    walletState.sync.synced_coins === walletState.sync.total_coins;
  const filesSynced =
    walletState.sync.checked_files === walletState.sync.total_files;
  const isSynced = coinsSynced && filesSynced;

  const peerMaxHeight =
    peers?.reduce((max, peer) => {
      return Math.max(max, peer.peak_height);
    }, 0) || 0;

  const className = isCollapsed ? 'h-5 w-5' : 'h-4 w-4';

  return (
    <nav
      className={`grid font-medium font-body ${isCollapsed ? 'gap-1' : ''}`}
      role='navigation'
      aria-label={t`Secondary navigation`}
    >
      <NavLink
        url={'/peers'}
        isCollapsed={isCollapsed}
        message={
          isSynced ? (
            <>
              {peerMaxHeight ? (
                <Plural
                  value={peerCount}
                  one='# peer synced'
                  other='# peers synced'
                />
              ) : (
                <Trans>Connecting...</Trans>
              )}
            </>
          ) : coinsSynced ? (
            <Trans>
              Downloading {checkedFiles} / {totalFiles}
            </Trans>
          ) : (
            <Trans>
              Syncing {syncedCoins} / {totalCoins}
            </Trans>
          )
        }
        customTooltip={
          <>
            {peerCount} {peerCount === 1 ? t`peer` : t`peers`}{' '}
            {isSynced ? (
              peerMaxHeight ? (
                <Trans>synced to peak {peerMaxHeight}</Trans>
              ) : (
                <Trans>connecting...</Trans>
              )
            ) : (
              <Trans>
                with {syncedCoins} / {totalCoins} coins synced
              </Trans>
            )}
          </>
        }
      >
        {isSynced && peerMaxHeight > 0 ? (
          <MonitorCheck
            className={`${className} text-emerald-600`}
            aria-hidden='true'
          />
        ) : (
          <MonitorCog
            className={`${className} text-yellow-600`}
            aria-hidden='true'
          />
        )}
      </NavLink>

      {update && (
        <NavLink
          url={openRelease}
          isCollapsed={isCollapsed}
          message={t`Update Available`}
          customTooltip={
            <Trans>
              Sage {updateVersion} is available. Open its release page to
              download it.
            </Trans>
          }
        >
          <CircleArrowUp
            className={`${className} text-primary`}
            aria-hidden='true'
          />
        </NavLink>
      )}

      <NavLink
        url={'/settings'}
        isCollapsed={isCollapsed}
        message={<Trans>Settings</Trans>}
      >
        <Cog className={className} aria-hidden='true' />
      </NavLink>

      {isCollapsed ? (
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              type='button'
              onClick={logout}
              className='flex items-center justify-center p-2 rounded-full text-lg md:text-base text-muted-foreground hover:text-primary transition-all'
              aria-label={t`All Wallets`}
            >
              <LogOut className='h-5 w-5' aria-hidden='true' />
            </button>
          </TooltipTrigger>
          <TooltipContent side='right' role='tooltip'>
            <Trans>All Wallets</Trans>
          </TooltipContent>
        </Tooltip>
      ) : (
        <button
          type='button'
          onClick={logout}
          className='flex items-center gap-3 px-2 rounded-lg py-1.5 text-lg md:text-base text-muted-foreground hover:text-primary transition-all'
        >
          <LogOut className={className} aria-hidden='true' />
          <Trans>All Wallets</Trans>
        </button>
      )}
    </nav>
  );
}
