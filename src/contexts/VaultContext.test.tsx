// @vitest-environment jsdom
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { useWallet } from './WalletContext';
import { useVault, VaultProvider } from './VaultContext';

const mocks = vi.hoisted(() => ({
  getVault: vi.fn(),
  listen: vi.fn(),
}));
vi.mock('@/bindings', () => ({
  commands: { getVault: mocks.getVault },
  events: { syncEvent: { listen: mocks.listen } },
}));
vi.mock('@/contexts/WalletContext', async () => {
  const { createContext, useContext } = await import('react');
  const WalletContext = createContext({
    wallet: { fingerprint: 1 },
    isVault: true,
    isTransactionDisabled: false,
  });
  return { WalletContext, useWallet: () => useContext(WalletContext) };
});

function Status() {
  const { vault } = useVault();
  const { isTransactionDisabled } = useWallet();
  return (
    <span>
      {vault?.state} {isTransactionDisabled ? 'disabled' : 'enabled'}
    </span>
  );
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.resetAllMocks();
});

it('keeps the newer recovery warning and continues polling after a late active reply', async () => {
  vi.useFakeTimers();
  let finish!: (value: unknown) => void;
  const recovering = { vault: { state: 'recovering', recovery: {} } };
  mocks.listen.mockResolvedValue(() => undefined);
  mocks.getVault
    .mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    )
    .mockResolvedValue(recovering);
  render(
    <VaultProvider>
      <Status />
    </VaultProvider>,
  );
  await act(async () =>
    mocks.listen.mock.calls[0][0]({ payload: { type: 'vault' } }),
  );
  expect(screen.getByText('recovering disabled')).toBeTruthy();
  await act(async () =>
    finish({
      vault: { state: 'active', setup: { custody: { can_sign: true } } },
    }),
  );
  expect(screen.getByText('recovering disabled')).toBeTruthy();
  await act(async () => {
    await vi.advanceTimersByTimeAsync(10_000);
  });
  expect(mocks.getVault).toHaveBeenCalledTimes(3);
});

const active = {
  vault: { state: 'active', setup: { custody: { can_sign: true } } },
};
const recovery = { vault: { state: 'recovering', recovery: {} } };

function deferredRead() {
  let resolve!: (reply: unknown) => void;
  mocks.getVault.mockReturnValueOnce(
    new Promise((finish) => {
      resolve = finish;
    }),
  );
  return (reply: unknown) => act(async () => resolve(reply));
}

function sync() {
  return act(async () =>
    mocks.listen.mock.calls[0][0]({ payload: { type: 'coin_state' } }),
  );
}

it('shows recovery during a burst and ignores an older recovery after it ends', async () => {
  mocks.listen.mockResolvedValue(() => undefined);
  const first = deferredRead();
  const second = deferredRead();
  const third = deferredRead();
  render(
    <VaultProvider>
      <Status />
    </VaultProvider>,
  );
  await sync();
  await sync();
  await second(recovery);
  expect(screen.getByText('recovering disabled')).toBeTruthy();
  await third(active);
  await first(recovery);
  expect(screen.getByText('active enabled')).toBeTruthy();
});

it('keeps a successful response and retries a later failed refresh without another event', async () => {
  vi.useFakeTimers();
  const log = vi.spyOn(console, 'error').mockImplementation(() => undefined);
  try {
    mocks.listen.mockResolvedValue(() => undefined);
    const first = deferredRead();
    mocks.getVault
      .mockRejectedValueOnce(new Error('busy'))
      .mockResolvedValue(recovery);
    render(
      <VaultProvider>
        <Status />
      </VaultProvider>,
    );
    await sync();
    await first(active);
    expect(screen.getByText('active enabled')).toBeTruthy();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(screen.getByText('recovering disabled')).toBeTruthy();
  } finally {
    log.mockRestore();
  }
});
