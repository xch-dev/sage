// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { PendingBridgeApprovalView } from 'sage-system-app-sdk';
import { App } from './App';

const host = vi.hoisted(() => ({
  pending: [] as unknown[],
  changed: (_event: { approvals: unknown[] }): void => undefined,
  resolve: vi.fn(async (_input: unknown): Promise<void> => undefined),
}));

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('sage-system-app-sdk', () => {
  // The app's effects depend on the client, so it has to stay the same.
  const client = {
    runtimeManager: {
      getActiveTaskbarRuntime: async () => ({
        app: {
          common: {
            identity: { id: 'app' },
            activeSnapshot: { manifest: { name: 'Test app' } },
          },
        },
      }),
      onActiveTaskbarRuntimeChanged: () => () => undefined,
      closeSelf: async () => undefined,
    },
    bridgeApprovals: {
      listPending: async () => [...host.pending],
      onChanged: (handler: typeof host.changed) => {
        host.changed = handler;
        return () => undefined;
      },
      resolve: host.resolve,
    },
  };
  return { useSageSystemClient: () => client };
});
vi.mock('sage-app-ui', async (original) => ({
  ...(await original<object>()),
  appIconFromCommonView: () => null,
}));

/** Tells the window that its size, or its content's, changed. */
let resized = () => {};

/** jsdom lays nothing out, so this is how tall the request and the window are. */
const layout = { scrollHeight: 0, clientHeight: 0 };

function request(approvalId: string): PendingBridgeApprovalView {
  return {
    approvalId,
    appId: 'app',
    expiresAtMs: Date.now() + 180_000 + host.pending.length,
    approval: { kind: 'signMessage', message: approvalId, publicKey: '0xab' },
  } as PendingBridgeApprovalView;
}

const settle = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
const approve = () =>
  screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' });
const cue = () => screen.queryByText('Scroll to the end to approve.');

async function show(...ids: string[]) {
  for (const id of ids) host.pending.push(request(id));
  const view = render(<App />);
  await settle();
  return view;
}

function scrollTo(top: number) {
  const body = screen.getByRole('main');
  body.scrollTop = top;
  fireEvent.scroll(body);
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal(
    'ResizeObserver',
    class {
      constructor(callback: () => void) {
        resized = callback;
      }
      observe() {}
      disconnect() {}
    },
  );
  Object.assign(layout, { scrollHeight: 100, clientHeight: 200 });
  for (const side of ['scrollHeight', 'clientHeight'] as const) {
    vi.spyOn(HTMLElement.prototype, side, 'get').mockImplementation(
      () => layout[side],
    );
  }
  host.pending = [];
  host.resolve.mockImplementation(async (input) => {
    const { approvalId } = input as { approvalId: string };
    host.pending = (host.pending as PendingBridgeApprovalView[]).filter(
      (pending) => pending.approvalId !== approvalId,
    );
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  host.resolve.mockReset();
});

it("can't be approved in its first second, and neither can the next one", async () => {
  await show('first', 'second');

  await settle(900);
  expect(approve().disabled).toBe(true);
  fireEvent.click(approve());
  expect(host.resolve).not.toHaveBeenCalled();

  await settle(200);
  fireEvent.click(approve());
  await settle();
  expect(host.resolve).toHaveBeenCalledExactlyOnceWith(
    expect.objectContaining({ approvalId: 'first', approved: true }),
  );

  expect(screen.getByText('second')).toBeTruthy();
  await settle(900);
  expect(approve().disabled).toBe(true);
  await settle(200);
  expect(approve().disabled).toBe(false);
});

it('starts the second over when the request it shows is replaced', async () => {
  await show('first');
  await settle(900);

  // The first one was cancelled, for example because its app was reloaded.
  act(() => host.changed({ approvals: [request('second')] }));
  await settle(900);
  expect(approve().disabled).toBe(true);
  await settle(200);
  expect(approve().disabled).toBe(false);
});

it('starts the second over when the window is shown again', async () => {
  await show('first');
  await settle(1100);
  expect(approve().disabled).toBe(false);

  fireEvent(document, new Event('visibilitychange'));
  expect(approve().disabled).toBe(true);
  await settle(1100);
  expect(approve().disabled).toBe(false);
});

it("can't be approved until the user scrolled to the end, each time", async () => {
  layout.scrollHeight = 500;
  await show('first', 'second');
  await settle(1100);
  expect(approve().disabled).toBe(true);
  expect(cue()).not.toBeNull();

  scrollTo(100);
  expect(approve().disabled).toBe(true);
  scrollTo(300);
  expect(approve().disabled).toBe(false);
  expect(cue()).toBeNull();
  // Having read it, the user can go back up to check something.
  scrollTo(0);
  expect(approve().disabled).toBe(false);

  scrollTo(300);
  fireEvent.click(approve());
  await settle(1100);
  expect(screen.getByText('second')).toBeTruthy();
  expect(screen.getByRole('main').scrollTop).toBe(0);
  expect(approve().disabled).toBe(true);
  expect(cue()).not.toBeNull();
});

it('needs no scrolling once the window is big enough', async () => {
  layout.scrollHeight = 500;
  await show('first');
  await settle(1100);
  expect(approve().disabled).toBe(true);

  layout.clientHeight = 500;
  act(() => resized());
  expect(approve().disabled).toBe(false);
});

it('can be rejected right away', async () => {
  layout.scrollHeight = 500;
  await show('first');

  fireEvent.click(screen.getByRole('button', { name: 'Reject' }));
  await settle();
  expect(host.resolve).toHaveBeenCalledExactlyOnceWith(
    expect.objectContaining({ approvalId: 'first', approved: false }),
  );
});
