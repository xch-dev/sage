// @vitest-environment jsdom
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import type { ComponentProps } from 'react';
import type {
  AppUpdateTargetView,
  SageAppCommonView,
  SageAppPackageManifest,
  UserBridgeCapability,
  UserSageAppPendingUpdateView,
} from 'sage-system-app-sdk';
import { afterEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { UpdateReviewBody } from './UpdateReviewBody';

const { applyUpdate, closeSelf, getReviewContext } = vi.hoisted(() => ({
  applyUpdate: vi.fn(),
  closeSelf: vi.fn(),
  getReviewContext: vi.fn(),
}));

vi.mock('sage-system-app-sdk', () => {
  const client = {
    appUpdate: { applyUpdate, getReviewContext },
    capabilities: { listUserDefinitions: async () => [] },
    wallet: { listWallets: async () => ({ wallets: [] }) },
    runtimeManager: { closeSelf },
  };
  return {
    getSageSystemClient: async () => client,
    useSageSystemClient: () => client,
    formatSageError: String,
  };
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

it('allows retrying or closing an unavailable review', async () => {
  vi.stubGlobal('__TAURI_OS_PLUGIN_INTERNALS__', { platform: 'macos' });
  window.history.replaceState(null, '', '?appId=test.app');
  getReviewContext.mockRejectedValue('Unable to reach the publisher.');
  render(<App />);
  fireEvent.click(await screen.findByRole('button', { name: 'Retry' }));
  fireEvent.click(await screen.findByRole('button', { name: 'Close' }));
  expect(getReviewContext).toHaveBeenCalledTimes(2);
  expect(closeSelf).toHaveBeenCalledOnce();
  expect(applyUpdate).not.toHaveBeenCalled();
});

const cases = [
  {
    kind: 'installed',
    capability: 'wallet.get_secret_key',
    label: 'Read wallet secret key',
    retained: true,
  },
  {
    kind: 'recoverable',
    capability: 'wallet.send_xch_auto_submit',
    label: 'Automatic XCH send',
    retained: false,
  },
  { kind: 'installed', capability: null, label: null, retained: false },
] as const;

function renderReview({
  kind,
  capability,
  label,
  retained,
}: (typeof cases)[number]) {
  vi.stubGlobal('__TAURI_OS_PLUGIN_INTERNALS__', { platform: 'macos' });
  const required: UserBridgeCapability[] =
    kind === 'installed' ? ['wallet.get_wallet'] : [];
  const appUrl = 'https://example.com/app/';
  const manifest = { name: 'Test app' } as SageAppPackageManifest;
  const pendingUpdate: UserSageAppPendingUpdateView = {
    manifest,
    appUrl,
    manifestHash: 'reviewed',
    decision: {
      kind: 'review',
      sensitiveGrants: capability ? [{ capability, retained }] : [],
      requiredUserGrantableCapabilities: required,
      requiredNetworkWhitelist: [],
      requiredNetworkWhitelistByNetwork: {},
    },
  };
  const id = 'test.app';
  const common = {
    identity: { id },
    activeSnapshot: { manifest },
  } as SageAppCommonView;
  const target: AppUpdateTargetView =
    kind === 'installed'
      ? {
          kind,
          app: {
            common,
            source: { kind: 'url', app_url: appUrl },
            pendingUpdate,
          },
        }
      : {
          kind,
          app: {
            id,
            appDir: 'app',
            error: 'Missing snapshot',
            manifestHeader: manifest,
          },
          pendingUpdate,
        };
  const flags = {
    externallyObservable: false,
    accessesSensitiveSecret: false,
    requestableByApp: true,
    userGrantable: true,
  };
  const state: ComponentProps<typeof UpdateReviewBody>['state'] = {
    kind: 'ready',
    mode: 'review-update',
    permissionsContext: null,
    wallets: [],
    updateContext: {
      target,
      preview: {
        appUrl,
        manifestHash: pendingUpdate.manifestHash,
        icon: null,
        manifest: { kind: 'full', manifest },
      },
    },
    definitions: [
      {
        key: 'wallet.get_wallet',
        label: 'Read wallet',
        description: 'Wallet details',
        flags,
      },
      ...(capability
        ? [{ key: capability, label, description: label, flags }]
        : []),
    ],
  };

  render(<UpdateReviewBody state={state} onReload={vi.fn()} />);
  return { required, id };
}

it('cancels a sensitive update without applying it', async () => {
  renderReview(cases[0]);
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(closeSelf).toHaveBeenCalledOnce());
  expect(applyUpdate).not.toHaveBeenCalled();
});

it.each(cases)(
  'reviews $kind updates with $capability separately from new grants',
  async (example) => {
    const { capability, label, retained } = example;
    const { required, id } = renderReview(example);

    if (label) {
      screen.getByText('Sensitive permissions');
      screen.getByText(label);
      screen.getByText(retained ? 'Kept' : 'Removed');
    } else {
      expect(screen.queryByText('Sensitive permissions')).toBeNull();
    }
    screen.getByText(
      required.length
        ? 'Read wallet'
        : 'This update does not require any new permissions.',
    );

    const confirm = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Confirm update',
    });
    await waitFor(() => expect(confirm.disabled).toBe(false));
    expect(applyUpdate).not.toHaveBeenCalled();
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(applyUpdate).toHaveBeenCalledWith({
        appId: id,
        reviewedManifestHash: 'reviewed',
        reviewedSensitiveCapabilities: capability ? [capability] : [],
        additionalGrantedPermissions: {
          capabilities: required,
          network: { whitelist: [], whitelistByNetwork: {} },
        },
      }),
    );
    await waitFor(() => expect(closeSelf).toHaveBeenCalledOnce());
    expect(applyUpdate).toHaveBeenCalledOnce();
  },
);
