import { DEEP_LINK_NAV_STATE } from '@/components/DeepLinkNotice';
import { useWallet } from '@/contexts/WalletContext';
import { useWalletConnect } from '@/hooks/useWalletConnect';
import { supportsSageApps } from '@/lib/apps/platform';
import { DeepLink, isDeepLink, parseDeepLinkUrl } from '@/lib/deepLink';
import { offersEnabled } from '@/lib/features';
import { addressInfo } from '@/lib/utils';
import { t } from '@lingui/core/macro';
import { useEffect, useRef, useState } from 'react';
import { NavigateFunction, useNavigate } from 'react-router-dom';
import { toast } from 'react-toastify';
import { commands, Network } from '../bindings';

// Matches SYSTEM_APP_APP_INSTALL_ID in crates/sage-apps
const APP_INSTALL_ID = 'app-install';

// How long a site has to leave the user alone after they cancel its connect link
const CONNECT_COOLDOWN_MS = 10_000;

// Set while the hook is mounted, so scanned and pasted links share its handling
let queueInAppLinks: ((urls: string[]) => void) | null = null;

/** Opens a scanned or pasted `sage:` link; returns false if `text` isn't one. */
export function openInAppDeepLink(text: string): boolean {
  if (!queueInAppLinks || !isDeepLink(text)) return false;

  queueInAppLinks([text.trim()]);
  return true;
}

interface PendingLink {
  link: DeepLink;
  /** From outside Sage, such as a web page, rather than scanned or pasted. */
  external: boolean;
  /** The user has agreed to open it. */
  confirmed?: boolean;
}

/** Handles `sage:` deep links; per-platform setup is in deep-links/README.md. */
export function useDeepLink() {
  const navigate = useNavigate();
  const { wallet, isInitialized } = useWallet();
  const { pair, connecting } = useWalletConnect();
  const [pending, setPending] = useState<PendingLink | null>(null);
  const [linkToConfirm, setLinkToConfirm] = useState<DeepLink | null>(null);
  const connectCooldownEnd = useRef(0);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let isMounted = true;

    // The first actionable link wins; unusable ones before it get a toast
    const queueFirstActionable = (urls: string[], external: boolean) => {
      for (const url of urls) {
        const result = parseDeepLinkUrl(url);
        if (result.ok) {
          setPending({ link: result.link, external });
          return;
        }

        if (result.error === 'unsupported_action' && result.action) {
          const action = result.action;
          toast.error(t`Unsupported deep link action: ${action}`, {
            toastId: 'link-unsupported',
          });
        } else {
          toast.error(t`Invalid deep link`, { toastId: 'link-invalid' });
        }
      }
    };
    queueInAppLinks = (urls) => queueFirstActionable(urls, false);

    (async () => {
      try {
        const { getCurrent, onOpenUrl } =
          await import('@tauri-apps/plugin-deep-link');

        // A link the app was launched with. The plugin keeps returning the
        // latest link it saw, so skip it if this webview already handled it
        // (a reload or an Android activity restart remounts this hook).
        const initialUrls = await getCurrent();
        if (!isMounted) return;
        if (initialUrls && !wasHandled(initialUrls)) {
          queueFirstActionable(initialUrls, true);
        }

        // Links opened while running; the single-instance plugin forwards
        // these from a second launch on Windows and Linux
        const stop = await onOpenUrl((urls) => {
          wasHandled(urls);
          queueFirstActionable(urls, true);
        });
        if (isMounted) unlisten = stop;
        else stop();
      } catch (error) {
        // The plugin isn't available on every platform or configuration
        console.warn('Deep link handler not available:', error);
      }
    })();

    return () => {
      isMounted = false;
      queueInAppLinks = null;
      unlisten?.();
    };
  }, []);

  // A cold-launch link can arrive before WalletContext's initial lookup has
  // settled, so hold it until then rather than reporting "not logged in"
  useEffect(() => {
    if (!pending || !isInitialized) return;
    setPending(null);

    if (!wallet) {
      toast.error(t`Please log into a wallet first`, {
        toastId: 'link-no-wallet',
      });
      return;
    }

    const { link, external, confirmed } = pending;
    if (link.action === 'take_offer' && !offersEnabled) {
      toast.error(t`Offers aren't available in this version of Sage`);
      return;
    }
    if (link.action === 'install_app' && !supportsSageApps) {
      toast.error(t`Sage apps aren't supported on this device`);
      return;
    }

    if (link.action === 'connect') {
      if (link.expiresAt !== undefined && link.expiresAt <= Date.now()) {
        toast.error(
          t`This connection link has expired. Get a new one from the site`,
          { toastId: 'connect-expired' },
        );
        return;
      }
      if (connecting) {
        toast.info(t`Sage is already connecting to a site`, {
          toastId: 'connect-busy',
        });
        return;
      }
      // Each link that arrives too soon restarts the wait, so a page that
      // keeps opening them can't keep asking
      if (external && Date.now() < connectCooldownEnd.current) {
        connectCooldownEnd.current = Date.now() + CONNECT_COOLDOWN_MS;
        toast.info(
          t`You just canceled a connection link. Wait 10 seconds, then retry`,
          { toastId: 'connect-cooldown' },
        );
        return;
      }
    }

    if (confirmed || (!external && isExpectedHere(link))) {
      if (link.action === 'connect') connectToSite(link.uri, pair);
      else openDeepLink(link, navigate);
    } else if (linkToConfirm) {
      // Swapping it would let one link collect the answer meant for another
      if (JSON.stringify(link) !== JSON.stringify(linkToConfirm)) {
        toast.info(
          t`Another link was ignored. Answer the first one, then retry`,
          { toastId: 'link-ignored' },
        );
      }
    } else {
      setLinkToConfirm(link);
    }
  }, [
    pending,
    isInitialized,
    wallet,
    navigate,
    linkToConfirm,
    pair,
    connecting,
  ]);

  return {
    linkToConfirm,
    confirmLink: () => {
      setLinkToConfirm(null);
      // The wallet may have been logged out since the question was asked
      if (linkToConfirm) {
        setPending({ link: linkToConfirm, external: false, confirmed: true });
      }
    },
    dismissLink: () => {
      if (linkToConfirm?.action === 'connect') {
        connectCooldownEnd.current = Date.now() + CONNECT_COOLDOWN_MS;
      }
      setLinkToConfirm(null);
    },
  };
}

/** Whether a link that was scanned or pasted does what the current page is for. */
function isExpectedHere(link: DeepLink) {
  const page = window.location.hash.slice(1);
  return (
    (link.action === 'send' && page.startsWith('/wallet/send')) ||
    (link.action === 'take_offer' && page.startsWith('/offers')) ||
    (link.action === 'connect' && page.startsWith('/settings/connections'))
  );
}

/** Starts pairing. The site still needs approval in the connection dialog. */
async function connectToSite(
  uri: string,
  pair: (uri: string) => Promise<void>,
) {
  const toastId = toast.loading(t`Waiting for the site's connection request`);
  await pair(uri);
  toast.dismiss(toastId);
}

async function openDeepLink(
  link: Exclude<DeepLink, { action: 'connect' }>,
  navigate: NavigateFunction,
) {
  if (link.action === 'install_app') {
    // The installer is a modal shown over the apps launchpad. Only the URL
    // field is prefilled; nothing is fetched until the user asks to review it.
    navigate('/apps');

    // Starting the installer while it's open just returns the open one, which
    // keeps its own URL, so say so rather than appear to ignore the link
    const runtimes = await commands.appsListRuntimes().catch(() => []);
    if (runtimes.some((r) => r.app.common.identity.id === APP_INSTALL_ID)) {
      toast.info(t`The app installer is already open`);
      return;
    }

    await commands
      .appsStartSystemApp({
        kind: 'appInstall',
        source: { kind: 'selectSource', app_url: link.url },
      })
      .catch(() => toast.error(t`Couldn't open the app installer`));
    return;
  }

  if (link.action === 'take_offer') {
    // Every marketplace a link can name is mainnet-only. Raw offer strings
    // don't say which network they're for, so they can't be checked here.
    if (link.offer.startsWith('https://')) {
      const network = await commands.getNetwork({}).catch(() => null);
      if (network && network.kind !== 'mainnet') {
        const walletPrefix = prefixOf(network.network);
        toast.error(
          t`This offer link is for mainnet; your wallet is on ${walletPrefix}`,
        );
        return;
      }
    }

    const query = link.fee
      ? `?${new URLSearchParams({ fee: link.fee }).toString()}`
      : '';
    navigate(`/offers/view/${encodeURIComponent(link.offer)}${query}`, {
      state: DEEP_LINK_NAV_STATE,
    });
    return;
  }

  // The parser accepts any network's address; the wallet decides whether it
  // matches the active network, the same check the send form applies
  const isActiveNetwork = await commands
    .validateAddress(link.address)
    .catch(() => false);

  if (!isActiveNetwork) {
    const linkPrefix = addressInfo(link.address).prefix;
    const walletPrefix = await commands
      .getNetwork({})
      .then(({ network }) => prefixOf(network))
      .catch(() => null);

    toast.error(
      walletPrefix
        ? t`This link is for a different network (${linkPrefix}); your wallet is on ${walletPrefix}`
        : t`This link is for a different network (${linkPrefix})`,
    );
    return;
  }

  if (link.assetId) {
    const assetId = link.assetId;
    const { token } = await commands
      .getToken({ asset_id: assetId })
      .catch(() => ({ token: null }));

    if (!token) {
      toast.error(t`Unknown asset ${assetId}: it isn't in your wallet`);
      return;
    }
  }

  const params = new URLSearchParams({ address: link.address });
  if (link.amount) params.set('amount', link.amount);
  if (link.fee) params.set('fee', link.fee);
  if (link.memos) params.set('memos', link.memos);

  navigate(`/wallet/send/${link.assetId ?? 'xch'}?${params.toString()}`, {
    state: DEEP_LINK_NAV_STATE,
  });
}

const HANDLED_KEY = 'sage-deep-link-handled';

// Records `urls` as the latest link this webview handled, returning whether it
// already was. Session storage survives a reload but not an app restart. The key
// in a connect link is a secret, so it's left out.
function wasHandled(urls: string[]) {
  const value = JSON.stringify(urls).replace(
    /(symKey(?:=|%3D))[0-9a-f]+/gi,
    '$1',
  );
  try {
    if (sessionStorage.getItem(HANDLED_KEY) === value) return true;
    sessionStorage.setItem(HANDLED_KEY, value);
  } catch {
    // Storage can be unavailable; a replay is better than a lost link
  }
  return false;
}

function prefixOf(network: Network) {
  return network.prefix ?? network.ticker.toLowerCase();
}
