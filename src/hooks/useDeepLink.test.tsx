// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest';

const XCH = 'xch1zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygs3fazuv';
const TXCH = 'txch1zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygsuw65al';
const ASSET_ID =
  'db1a9020d48d9d4ad22631b66ab4b9ebd3637ef7758ad38881348c5d24c38f20';
const OFFER_URL =
  'https://dexie.space/offers/6SEZH1GT5y1ecdaDKpSNCDVSDj4f8J2yjmsuBLyLmqYi';

const mocks = vi.hoisted(() => ({
  navigate: vi.fn(),
  toast: {
    error: vi.fn(),
    info: vi.fn(),
    loading: vi.fn(() => 'loading'),
    dismiss: vi.fn(),
  },
  walletConnect: { pair: vi.fn(async () => undefined), connecting: false },
  wallet: { wallet: null as object | null, isInitialized: false },
  platform: { supportsSageApps: true },
  features: { offersEnabled: true },
  initialUrls: null as string[] | null,
  onOpenUrl: null as ((urls: string[]) => void) | null,
  commands: {
    validateAddress: vi.fn(),
    getNetwork: vi.fn(),
    getToken: vi.fn(),
    appsListRuntimes: vi.fn(),
    appsStartSystemApp: vi.fn(),
  },
}));

vi.mock('react-router-dom', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-router-dom')>()),
  useNavigate: () => mocks.navigate,
}));
vi.mock('react-toastify', () => ({ toast: mocks.toast }));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => mocks.wallet }));
vi.mock('@/hooks/useWalletConnect', () => ({
  useWalletConnect: () => mocks.walletConnect,
}));
vi.mock('@/lib/apps/platform', () => ({
  get supportsSageApps() {
    return mocks.platform.supportsSageApps;
  },
}));
vi.mock('@/lib/features', () => ({
  get offersEnabled() {
    return mocks.features.offersEnabled;
  },
}));
vi.mock('@/bindings', () => ({ commands: mocks.commands }));
vi.mock('@tauri-apps/plugin-deep-link', () => ({
  getCurrent: async () => mocks.initialUrls,
  onOpenUrl: async (handler: (urls: string[]) => void) => {
    mocks.onOpenUrl = handler;
    return () => {
      mocks.onOpenUrl = null;
    };
  },
}));

const { openInAppDeepLink, useDeepLink } = await import('./useDeepLink');

const MAINNET = { kind: 'mainnet', network: { prefix: 'xch', ticker: 'XCH' } };
const TESTNET = {
  kind: 'testnet',
  network: { prefix: 'txch', ticker: 'TXCH' },
};
const FROM_LINK = { state: { fromDeepLink: true } };

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

beforeEach(() => {
  vi.clearAllMocks();
  sessionStorage.clear();
  window.location.hash = '';
  mocks.wallet = { wallet: {}, isInitialized: true };
  mocks.platform.supportsSageApps = true;
  mocks.features.offersEnabled = true;
  mocks.walletConnect.connecting = false;
  mocks.initialUrls = null;
  mocks.commands.validateAddress.mockResolvedValue(true);
  mocks.commands.getNetwork.mockResolvedValue(MAINNET);
  mocks.commands.getToken.mockResolvedValue({ token: { asset_id: ASSET_ID } });
  mocks.commands.appsListRuntimes.mockResolvedValue([]);
  mocks.commands.appsStartSystemApp.mockResolvedValue({});
});

afterEach(cleanup);

// Mounts the hook and waits until it is listening for links
async function mount() {
  const hook = renderHook(() => useDeepLink());
  await waitFor(() => expect(mocks.onOpenUrl).not.toBeNull());
  return hook;
}

// Opens a link from outside Sage and agrees to it, if Sage asks
async function open(url: string) {
  const hook = await mount();
  await act(async () => mocks.onOpenUrl?.([url]));
  await act(async () => hook.result.current.confirmLink());
}

describe('useDeepLink', () => {
  describe('wallet state', () => {
    it('holds a cold-launch link until the wallet lookup settles', async () => {
      mocks.wallet = { wallet: null, isInitialized: false };
      mocks.initialUrls = [`sage:send?address=${XCH}`];
      const hook = await mount();
      expect(mocks.navigate).not.toHaveBeenCalled();
      expect(mocks.toast.error).not.toHaveBeenCalled();

      mocks.wallet = { wallet: {}, isInitialized: true };
      hook.rerender();
      await waitFor(() =>
        expect(hook.result.current.linkToConfirm).not.toBeNull(),
      );
      await act(async () => hook.result.current.confirmLink());

      await waitFor(() =>
        expect(mocks.navigate).toHaveBeenCalledWith(
          `/wallet/send/xch?address=${XCH}`,
          FROM_LINK,
        ),
      );
    });

    it('does not replay the launch link when the hook remounts', async () => {
      mocks.initialUrls = [`sage:send?address=${XCH}`];
      const first = await mount();
      await waitFor(() =>
        expect(first.result.current.linkToConfirm).not.toBeNull(),
      );
      first.unmount();

      const second = await mount();
      await act(() => Promise.resolve());
      expect(second.result.current.linkToConfirm).toBeNull();
    });

    it('asks the user to log in when there is no wallet', async () => {
      mocks.wallet = { wallet: null, isInitialized: true };
      await open(`sage:send?address=${XCH}`);
      expect(mocks.toast.error).toHaveBeenCalledWith(
        'Please log into a wallet first',
        { toastId: 'link-no-wallet' },
      );
      expect(mocks.navigate).not.toHaveBeenCalled();
    });
  });

  describe('links from outside Sage', () => {
    const link = `sage:take_offer?url=${encodeURIComponent(OFFER_URL)}`;

    it('does nothing until the user agrees', async () => {
      const hook = await mount();
      await act(async () => mocks.onOpenUrl?.([link]));
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      expect(mocks.navigate).not.toHaveBeenCalled();

      await act(async () => hook.result.current.dismissLink());
      expect(hook.result.current.linkToConfirm).toBeNull();
      expect(mocks.navigate).not.toHaveBeenCalled();
    });

    it('keeps asking about the first link when another arrives', async () => {
      const hook = await mount();
      const first = `sage:send?address=${XCH}&amount=1`;
      await act(async () => mocks.onOpenUrl?.([first]));
      await act(async () =>
        mocks.onOpenUrl?.([`sage:send?address=${XCH}&amount=999`]),
      );
      expect(mocks.toast.info).toHaveBeenCalledWith(
        'Another link was ignored. Answer the first one, then retry',
        { toastId: 'link-ignored' },
      );
      await act(async () => hook.result.current.confirmLink());
      await waitFor(() =>
        expect(mocks.navigate).toHaveBeenCalledWith(
          `/wallet/send/xch?address=${XCH}&amount=1`,
          FROM_LINK,
        ),
      );
      expect(mocks.navigate).toHaveBeenCalledTimes(1);
    });

    it('says nothing when the same link arrives twice', async () => {
      const hook = await mount();
      await act(async () => mocks.onOpenUrl?.([link]));
      await act(async () => mocks.onOpenUrl?.([link]));
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      expect(mocks.toast.info).not.toHaveBeenCalled();
    });

    it('asks even on the page the link is for', async () => {
      window.location.hash = '#/wallet/send/xch';
      const hook = await mount();
      await act(async () => mocks.onOpenUrl?.([`sage:send?address=${XCH}`]));
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      expect(mocks.navigate).not.toHaveBeenCalled();
    });

    it("doesn't ask about a link that can't open", async () => {
      mocks.features.offersEnabled = false;
      const hook = await mount();
      await act(async () => mocks.onOpenUrl?.([link]));
      expect(hook.result.current.linkToConfirm).toBeNull();
      expect(mocks.toast.error).toHaveBeenCalledTimes(1);
    });

    it('opens nothing if the wallet was logged out meanwhile', async () => {
      const hook = await mount();
      await act(async () => mocks.onOpenUrl?.([link]));
      mocks.wallet = { wallet: null, isInitialized: true };
      hook.rerender();
      await act(async () => hook.result.current.confirmLink());
      expect(mocks.toast.error).toHaveBeenCalledWith(
        'Please log into a wallet first',
        { toastId: 'link-no-wallet' },
      );
      expect(mocks.navigate).not.toHaveBeenCalled();
    });
  });

  describe('unusable links', () => {
    it('reports an invalid link', async () => {
      await open('sage:send');
      expect(mocks.toast.error).toHaveBeenCalledWith('Invalid deep link', {
        toastId: 'link-invalid',
      });
    });

    it('names an unsupported action', async () => {
      await open('sage:create_offer?x=1');
      expect(mocks.toast.error).toHaveBeenCalledWith(
        'Unsupported deep link action: create_offer',
        { toastId: 'link-unsupported' },
      );
    });

    it('opens the first usable link after reporting the ones before it', async () => {
      const hook = await mount();
      await act(async () =>
        mocks.onOpenUrl?.(['sage:nope', `sage:send?address=${XCH}`]),
      );
      expect(mocks.toast.error).toHaveBeenCalledTimes(1);
      expect(hook.result.current.linkToConfirm).toEqual({
        action: 'send',
        address: XCH,
      });
    });
  });

  describe('send', () => {
    it('opens the send screen with the link details', async () => {
      await open(
        `sage:send?address=${XCH}&amount=10&fee=2&memos=hi&asset_id=${ASSET_ID}`,
      );
      await waitFor(() =>
        expect(mocks.navigate).toHaveBeenCalledWith(
          `/wallet/send/${ASSET_ID}?address=${XCH}&amount=10&fee=2&memos=hi`,
          FROM_LINK,
        ),
      );
    });

    it('rejects an address for another network, naming both', async () => {
      mocks.commands.validateAddress.mockResolvedValue(false);
      await open(`sage:send?address=${TXCH}`);
      await waitFor(() =>
        expect(mocks.toast.error).toHaveBeenCalledWith(
          'This link is for a different network (txch); your wallet is on xch',
        ),
      );
      expect(mocks.navigate).not.toHaveBeenCalled();
    });

    it('rejects an asset the wallet does not hold', async () => {
      mocks.commands.getToken.mockResolvedValue({ token: null });
      await open(`sage:send?address=${XCH}&asset_id=${ASSET_ID}`);
      await waitFor(() =>
        expect(mocks.toast.error).toHaveBeenCalledWith(
          `Unknown asset ${ASSET_ID}: it isn't in your wallet`,
        ),
      );
      expect(mocks.navigate).not.toHaveBeenCalled();
    });
  });

  describe('take_offer', () => {
    it("doesn't open offers in a build without them", async () => {
      mocks.features.offersEnabled = false;
      await open(`sage:take_offer?url=${encodeURIComponent(OFFER_URL)}`);
      expect(mocks.toast.error).toHaveBeenCalledWith(
        "Offers aren't available in this version of Sage",
      );
      expect(mocks.navigate).not.toHaveBeenCalled();
    });

    it('opens an offer page link on mainnet', async () => {
      await open(
        `sage:take_offer?url=${encodeURIComponent(OFFER_URL)}&fee=100`,
      );
      await waitFor(() =>
        expect(mocks.navigate).toHaveBeenCalledWith(
          `/offers/view/${encodeURIComponent(OFFER_URL)}?fee=100`,
          FROM_LINK,
        ),
      );
    });

    it('rejects an offer page link on testnet', async () => {
      mocks.commands.getNetwork.mockResolvedValue(TESTNET);
      await open(`sage:take_offer?url=${encodeURIComponent(OFFER_URL)}`);
      await waitFor(() =>
        expect(mocks.toast.error).toHaveBeenCalledWith(
          'This offer link is for mainnet; your wallet is on txch',
        ),
      );
      expect(mocks.navigate).not.toHaveBeenCalled();
    });
  });

  describe('install_app', () => {
    const LINK = 'sage:install_app?url=https://xch.place';

    it('opens the installer over the apps page with the URL prefilled', async () => {
      await open(LINK);
      await waitFor(() =>
        expect(mocks.commands.appsStartSystemApp).toHaveBeenCalledWith({
          kind: 'appInstall',
          source: { kind: 'selectSource', app_url: 'https://xch.place/' },
        }),
      );
      expect(mocks.navigate).toHaveBeenCalledWith('/apps');
    });

    it('leaves an open installer alone', async () => {
      mocks.commands.appsListRuntimes.mockResolvedValue([
        { app: { common: { identity: { id: 'app-install' } } } },
      ]);
      await open(LINK);
      await waitFor(() =>
        expect(mocks.toast.info).toHaveBeenCalledWith(
          'The app installer is already open',
        ),
      );
      expect(mocks.commands.appsStartSystemApp).not.toHaveBeenCalled();
    });

    it('reports that apps are unsupported on mobile', async () => {
      mocks.platform.supportsSageApps = false;
      await open(LINK);
      await waitFor(() =>
        expect(mocks.toast.error).toHaveBeenCalledWith(
          "Sage apps aren't supported on this device",
        ),
      );
      expect(mocks.navigate).not.toHaveBeenCalled();
    });
  });

  describe('openInAppDeepLink', () => {
    it('asks when a scanned or pasted link leaves the page it was for', async () => {
      window.location.hash = '#/wallet/send/xch';
      const hook = await mount();
      act(() => {
        openInAppDeepLink(
          `sage:take_offer?url=${encodeURIComponent(OFFER_URL)}`,
        );
      });
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      expect(mocks.navigate).not.toHaveBeenCalled();
    });

    it('opens a scanned or pasted sage: link the page is for without asking', async () => {
      window.location.hash = '#/wallet/send/xch';
      const hook = await mount();
      let handled = false;
      act(() => {
        handled = openInAppDeepLink(` sage:send?address=${XCH} `);
      });
      expect(handled).toBe(true);
      await waitFor(() => expect(mocks.navigate).toHaveBeenCalled());
      expect(hook.result.current.linkToConfirm).toBeNull();
    });

    it('treats a malformed sage: link as handled and reports it', async () => {
      await mount();
      let handled = false;
      act(() => {
        handled = openInAppDeepLink('sage:send');
      });
      expect(handled).toBe(true);
      expect(mocks.toast.error).toHaveBeenCalledWith('Invalid deep link', {
        toastId: 'link-invalid',
      });
    });

    it('leaves other text for the field', async () => {
      await mount();
      expect(openInAppDeepLink(XCH)).toBe(false);
    });

    it('does nothing once the hook is unmounted', async () => {
      const hook = await mount();
      hook.unmount();
      expect(openInAppDeepLink(`sage:send?address=${XCH}`)).toBe(false);
    });
  });

  describe('connect', () => {
    const SECRET = 'b2'.repeat(32);
    const pairing = (topic = 'a1') =>
      `wc:${topic.repeat(32)}@2?relay-protocol=irn&symKey=${SECRET}`;
    const connect = (uri = pairing()) =>
      `sage:connect?uri=${encodeURIComponent(uri)}`;
    const { walletConnect } = mocks;
    const arrive = (url: string) => act(async () => mocks.onOpenUrl?.([url]));

    afterEach(() => vi.useRealTimers());

    it('pairs only once the user agrees, and stays on the page', async () => {
      let finish: () => void = () => undefined;
      walletConnect.pair.mockImplementationOnce(
        () => new Promise((resolve) => (finish = () => resolve(undefined))),
      );
      const hook = await mount();
      await arrive(connect());
      expect(hook.result.current.linkToConfirm).toEqual({
        action: 'connect',
        uri: pairing(),
      });
      expect(walletConnect.pair).not.toHaveBeenCalled();

      await act(async () => hook.result.current.confirmLink());
      expect(walletConnect.pair).toHaveBeenCalledExactlyOnceWith(pairing());
      expect(mocks.navigate).not.toHaveBeenCalled();
      expect(mocks.toast.loading).toHaveBeenCalledTimes(1);
      expect(mocks.toast.dismiss).not.toHaveBeenCalled();

      await act(async () => finish());
      expect(mocks.toast.dismiss).toHaveBeenCalledWith('loading');
    });

    it('holds a cold-launch link until the wallet lookup settles', async () => {
      mocks.wallet = { wallet: null, isInitialized: false };
      mocks.initialUrls = [connect()];
      const hook = await mount();
      expect(hook.result.current.linkToConfirm).toBeNull();

      mocks.wallet = { wallet: {}, isInitialized: true };
      hook.rerender();
      await act(() => Promise.resolve());
      expect(hook.result.current.linkToConfirm?.action).toBe('connect');
      expect(walletConnect.pair).not.toHaveBeenCalled();
    });

    it('needs a wallet, both when it arrives and when it is opened', async () => {
      mocks.wallet = { wallet: null, isInitialized: true };
      const hook = await mount();
      await arrive(connect());
      expect(hook.result.current.linkToConfirm).toBeNull();

      mocks.wallet = { wallet: {}, isInitialized: true };
      hook.rerender();
      await arrive(connect());
      mocks.wallet = { wallet: null, isInitialized: true };
      hook.rerender();
      await act(async () => hook.result.current.confirmLink());
      expect(mocks.toast.error).toHaveBeenCalledTimes(2);
      expect(walletConnect.pair).not.toHaveBeenCalled();
    });

    it('refuses an expired link, before asking or when it is opened', async () => {
      vi.useFakeTimers({ toFake: ['Date'] });
      vi.setSystemTime(1_700_000_000_000);
      const hook = await mount();
      await arrive(connect(`${pairing()}&expiryTimestamp=1700000000`));
      expect(hook.result.current.linkToConfirm).toBeNull();
      expect(mocks.toast.error).toHaveBeenCalledExactlyOnceWith(
        'This connection link has expired. Get a new one from the site',
        { toastId: 'connect-expired' },
      );

      await arrive(connect(`${pairing()}&expiryTimestamp=1700000300`));
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      vi.setSystemTime(1_700_000_300_000);
      await act(async () => hook.result.current.confirmLink());
      expect(mocks.toast.error).toHaveBeenCalledTimes(2);
      expect(walletConnect.pair).not.toHaveBeenCalled();
    });

    it("doesn't ask while Sage is already connecting", async () => {
      walletConnect.connecting = true;
      const hook = await mount();
      await arrive(connect());
      expect(hook.result.current.linkToConfirm).toBeNull();
      expect(mocks.toast.info).toHaveBeenCalledWith(
        'Sage is already connecting to a site',
        { toastId: 'connect-busy' },
      );
    });

    it("doesn't start a second pairing if one began while it asked", async () => {
      const hook = await mount();
      await arrive(connect());
      walletConnect.connecting = true;
      hook.rerender();
      await act(async () => hook.result.current.confirmLink());
      expect(walletConnect.pair).not.toHaveBeenCalled();
    });

    it('stops a page asking again and again after a cancel', async () => {
      vi.useFakeTimers({ toFake: ['Date'] });
      vi.setSystemTime(1_700_000_000_000);
      const hook = await mount();
      await arrive(connect());
      await act(async () => hook.result.current.dismissLink());

      // Each one that comes too soon restarts the wait
      for (const topic of ['c3', 'd4']) {
        vi.setSystemTime(Date.now() + 9_000);
        await arrive(connect(pairing(topic)));
        expect(hook.result.current.linkToConfirm).toBeNull();
        expect(mocks.toast.info).toHaveBeenLastCalledWith(
          'You just canceled a connection link. Wait 10 seconds, then retry',
          { toastId: 'connect-cooldown' },
        );
      }

      vi.setSystemTime(Date.now() + 10_000);
      await arrive(connect());
      expect(hook.result.current.linkToConfirm).not.toBeNull();
    });

    it("doesn't hold back a scanned link or another action after a cancel", async () => {
      const hook = await mount();
      await arrive(connect());
      await act(async () => hook.result.current.dismissLink());

      await act(async () => {
        openInAppDeepLink(connect());
      });
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      await act(async () => hook.result.current.dismissLink());

      await arrive(`sage:send?address=${XCH}`);
      expect(hook.result.current.linkToConfirm?.action).toBe('send');
    });

    it("doesn't wait after another action was canceled", async () => {
      const hook = await mount();
      await arrive(`sage:send?address=${XCH}`);
      await act(async () => hook.result.current.dismissLink());
      await arrive(connect());
      expect(hook.result.current.linkToConfirm?.action).toBe('connect');
    });

    it('pairs straight away when pasted in the connection settings', async () => {
      window.location.hash = '#/settings/connections';
      await mount();
      await act(async () => {
        openInAppDeepLink(connect());
      });
      expect(walletConnect.pair).toHaveBeenCalledWith(pairing());
    });

    it('asks first when pasted elsewhere, or opened from outside there', async () => {
      window.location.hash = '#/wallet/send/xch';
      const hook = await mount();
      await act(async () => {
        openInAppDeepLink(connect());
      });
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      await act(async () => hook.result.current.confirmLink());
      walletConnect.pair.mockClear();

      window.location.hash = '#/settings/connections';
      await arrive(connect());
      expect(hook.result.current.linkToConfirm).not.toBeNull();
      expect(walletConnect.pair).not.toHaveBeenCalled();
    });

    it('leaves a plain wc: URI for the field', async () => {
      await mount();
      expect(openInAppDeepLink(pairing())).toBe(false);
    });

    it('keeps the secret out of session storage and messages', async () => {
      const hook = await mount();
      await arrive(connect());
      await arrive(connect(pairing('c3')));
      await act(async () => hook.result.current.confirmLink());
      await arrive(connect(pairing().slice(0, -1)));
      expect(mocks.toast.error).toHaveBeenCalledWith('Invalid deep link', {
        toastId: 'link-invalid',
      });

      const shown = Object.values(mocks.toast).map((fn) => fn.mock.calls);
      const stored = JSON.stringify({ ...sessionStorage });
      expect(stored).toContain('symKey');
      expect(stored + JSON.stringify(shown)).not.toContain('b2b2');
    });
  });
});
