// @vitest-environment jsdom

import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { UpdateReviewBody } from './UpdateReviewBody';

const { applyUpdate, closeSelf } = vi.hoisted(() => ({
  applyUpdate: vi.fn(async (_params: unknown) => {}),
  closeSelf: vi.fn(async () => {}),
}));

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('sage-system-app-sdk', async (original) => ({
  ...(await original<object>()),
  getSageSystemClient: async () => ({
    appUpdate: { applyUpdate },
    runtimeManager: { closeSelf },
  }),
}));

const site = { scheme: 'https', host: 'example.com' };
const flags = {
  externallyObservable: false,
  accessesSensitiveSecret: false,
  requestableByApp: true,
  userGrantable: true,
};
const definitions = [
  {
    key: 'wallet.get_contacts',
    label: 'Read contacts',
    description: 'Lists contacts.',
    flags,
    levels: ['readOnly', 'transact'],
  },
  {
    key: 'wallet.send_xch',
    label: 'Send XCH',
    description: 'Sends XCH.',
    flags,
    levels: ['transact'],
  },
  {
    key: 'wallet.get_secret_key',
    label: 'Read secret key',
    description: 'Reads the secret key.',
    flags,
    levels: [],
  },
  {
    key: 'storage.persistent_webview',
    label: 'Store data',
    description: 'Stores data.',
    flags,
    levels: null,
  },
];

type Network = {
  whitelist: (typeof site)[];
  whitelistByNetwork: Record<string, (typeof site)[]>;
};
const nowhere: Network = { whitelist: [], whitelistByNetwork: {} };

/** An app whose update also needs `required`. It keeps the websites in `keeps`. */
function review({
  required = 'wallet.get_contacts',
  level = 'readOnly' as string | null,
  has = nowhere,
  keeps = undefined as Network | undefined,
  damaged = false,
  reads = [] as string[],
  adds = nowhere,
}) {
  const manifest = {
    name: 'Test app',
    permissions: {
      capabilities: { required: [required], optional: [] },
      network: { whitelist: { required: [], optional: [] } },
    },
  };
  const pendingUpdate = {
    kept: { level, capabilities: reads, network: keeps ?? has },
    manifest,
    manifestHash: 'hash',
    decision: {
      kind: 'review',
      requiredUserGrantableCapabilities: [required],
      requiredNetworkWhitelist: adds.whitelist,
      requiredNetworkWhitelistByNetwork: adds.whitelistByNetwork,
    },
  };
  const app = {
    common: {
      identity: { id: 'app' },
      activeSnapshot: { manifest },
      grantedPermissions: { level, capabilities: reads, network: has },
    },
    pendingUpdate,
  };
  // Its own permissions can't be read, only what the update keeps.
  const damagedApp = { id: 'app', appDir: '', error: 'damaged' };
  return {
    definitions,
    updateContext: {
      target: damaged
        ? { kind: 'recoverable', app: damagedApp, pendingUpdate }
        : { kind: 'installed', app },
      preview: { manifest: { kind: 'full', manifest } },
      compatibility: null,
    },
  };
}

const show = (options: Parameters<typeof review>[0]) =>
  render(<UpdateReviewBody state={review(options)} onReload={vi.fn()} />);
const confirmButton = () =>
  screen.getByRole<HTMLButtonElement>('button', { name: 'Confirm update' });

let contentHeight = 100;

beforeEach(() => {
  contentHeight = 100;
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(100);
  vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(
    () => contentHeight,
  );
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

describe('UpdateReviewBody', () => {
  const warning = /can also contact websites/;

  it.each<[string, Parameters<typeof review>[0], boolean]>([
    ['no website', {}, false],
    ['a website it has', { has: { ...nowhere, whitelist: [site] } }, true],
    ['a new website', { adds: { ...nowhere, whitelist: [site] } }, true],
    [
      'a website it has on one network',
      { has: { ...nowhere, whitelistByNetwork: { mainnet: [site] } } },
      true,
    ],
    [
      'a website, but nothing from the level',
      {
        required: 'storage.persistent_webview',
        has: { ...nowhere, whitelist: [site] },
      },
      false,
    ],
    [
      'a website that the update drops',
      { has: { ...nowhere, whitelist: [site] }, keeps: nowhere },
      false,
    ],
    [
      'a website, and something it could read before',
      {
        required: 'storage.persistent_webview',
        reads: ['wallet.get_contacts'],
        has: { ...nowhere, whitelist: [site] },
      },
      true,
    ],
    ['no website, for a damaged app', { damaged: true }, false],
    [
      'a website that a damaged app keeps while it gains contacts',
      { damaged: true, has: { ...nowhere, whitelist: [site] } },
      true,
    ],
    [
      'a website that a damaged app keeps on one network',
      {
        damaged: true,
        has: { ...nowhere, whitelistByNetwork: { mainnet: [site] } },
      },
      true,
    ],
    [
      'a website that a damaged app keeps, and something it could read before',
      {
        damaged: true,
        required: 'storage.persistent_webview',
        reads: ['wallet.get_contacts'],
        has: { ...nowhere, whitelist: [site] },
      },
      true,
    ],
    [
      'a website that a damaged app keeps, but nothing from the level',
      {
        damaged: true,
        required: 'storage.persistent_webview',
        has: { ...nowhere, whitelist: [site] },
      },
      false,
    ],
    [
      'a website, but no level',
      { level: null, has: { ...nowhere, whitelist: [site] } },
      false,
    ],
  ])('warns an app with a level about websites: %s', (_, options, warns) => {
    show(options);
    expect(screen.queryByText(warning) !== null).toBe(warns);
  });

  it('keeps the level when the update fits it', async () => {
    show({});
    await waitFor(() => expect(confirmButton().disabled).toBe(false));
    fireEvent.click(confirmButton());
    await waitFor(() => expect(closeSelf).toHaveBeenCalled());
    expect(applyUpdate).toHaveBeenCalledWith({
      appId: 'app',
      reviewedManifestHash: 'hash',
      additionalGrantedPermissions: {
        level: 'readOnly',
        capabilities: ['wallet.get_contacts'],
        network: nowhere,
      },
    });
  });

  it('warns a damaged app that needs a new level about a website it keeps', () => {
    show({
      damaged: true,
      required: 'wallet.send_xch',
      has: { ...nowhere, whitelist: [site] },
    });
    expect(screen.queryByText(warning)).toBeNull();
    fireEvent.click(screen.getByRole('radio', { name: 'Transact' }));
    expect(screen.queryByText(warning)).not.toBeNull();
  });

  it('says what choosing individually keeps', async () => {
    show({ required: 'wallet.send_xch' });
    const keeps = /keeps the ones it has now.*can ask you for more again/;
    expect(screen.queryByText(keeps)).toBeNull();

    fireEvent.click(
      screen.getByRole('button', { name: 'Choose individually' }),
    );
    expect(screen.queryByText(keeps)).not.toBeNull();
    await waitFor(() => expect(confirmButton().disabled).toBe(false));
    fireEvent.click(confirmButton());
    await waitFor(() => expect(applyUpdate).toHaveBeenCalled());
    expect(applyUpdate.mock.lastCall).toMatchObject([
      {
        additionalGrantedPermissions: {
          level: null,
          capabilities: ['wallet.send_xch'],
        },
      },
    ]);
  });

  it('says that no level is enough before anything is picked', () => {
    show({ required: 'wallet.get_secret_key' });
    expect(
      screen.queryByText(/No level is enough.*needs: Read secret key/),
    ).not.toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(confirmButton().disabled).toBe(true);
  });

  it('waits for a new level, and until its summary has been seen', async () => {
    show({
      required: 'wallet.send_xch',
      has: { ...nowhere, whitelist: [site] },
    });
    // Lets the check after the first paint run, so that only the level is missing.
    await new Promise((resolve) => requestAnimationFrame(resolve));
    expect(confirmButton().disabled).toBe(true);
    expect(screen.queryByText(/can't ask for more/)).toBeNull();

    contentHeight = 300;
    fireEvent.click(screen.getByRole('radio', { name: 'Transact' }));
    expect(screen.queryByText(/it gets: Send XCH\.$/)).not.toBeNull();
    expect(screen.queryByText(warning)).not.toBeNull();
    expect(screen.queryByText(/can't ask for more/)).not.toBeNull();
    expect(confirmButton().disabled).toBe(true);

    const body = screen.getByRole('main');
    body.scrollTop = 200;
    fireEvent.scroll(body);
    expect(confirmButton().disabled).toBe(false);
    fireEvent.click(confirmButton());
    await waitFor(() => expect(applyUpdate).toHaveBeenCalled());
    expect(applyUpdate.mock.lastCall).toMatchObject([
      { additionalGrantedPermissions: { level: 'transact' } },
    ]);
  });
});
