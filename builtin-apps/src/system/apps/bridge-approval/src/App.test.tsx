// @vitest-environment jsdom

import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { App } from './App';

const { client, resolve } = vi.hoisted(() => {
  const resolve = vi.fn(async (_input: { approved: boolean }) => {});
  const definition = {
    key: 'wallet.send_xch',
    label: 'Send XCH',
    description: 'Sends XCH.',
    flags: {
      externallyObservable: true,
      accessesSensitiveSecret: false,
      requestableByApp: true,
      userGrantable: true,
    },
    levels: ['transact'],
  };
  const waiting = {
    approvalId: 'first',
    appId: 'app',
    expiresAtMs: Date.now() + 60_000,
    approval: {
      kind: 'capabilityGrant',
      capability: 'wallet.send_xch',
      definition,
    },
  };
  const runtime = {
    app: {
      common: {
        identity: { id: 'app' },
        activeSnapshot: { manifest: { name: 'Test app' } },
        icon: null,
      },
    },
  };
  const client = {
    bridgeApprovals: {
      listPending: async () => [waiting],
      onChanged: () => () => {},
      resolve,
    },
    runtimeManager: {
      getActiveTaskbarRuntime: async () => runtime,
      onActiveTaskbarRuntimeChanged: () => () => {},
      closeSelf: async () => {},
    },
  };
  return { client, resolve };
});

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('sage-system-app-sdk', async (original) => ({
  ...(await original<object>()),
  useSageSystemClient: () => client,
}));

afterEach(cleanup);

it('says why an approval was refused, and can still be rejected', async () => {
  resolve.mockRejectedValueOnce(new Error('You gave this app an access level'));
  render(<App />);
  fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));

  const alert = await screen.findByRole('alert');
  expect(alert.textContent).toBe('You gave this app an access level');

  fireEvent.click(screen.getByRole('button', { name: 'Reject' }));
  await waitFor(() => expect(resolve).toHaveBeenCalledTimes(2));
  expect(resolve.mock.lastCall?.[0].approved).toBe(false);
});
