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
    wallet: { fingerprint: 1 }, isVault: true, isTransactionDisabled: false,
  });
  return { WalletContext, useWallet: () => useContext(WalletContext) };
});

function Status() {
  const { vault } = useVault();
  const { isTransactionDisabled } = useWallet();
  return <span>{vault?.state} {isTransactionDisabled ? 'disabled' : 'enabled'}</span>;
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
  mocks.getVault.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }))
    .mockResolvedValue(recovering);
  render(<VaultProvider><Status /></VaultProvider>);
  await act(async () => mocks.listen.mock.calls[0][0]({ payload: { type: 'vault' } }));
  expect(screen.getByText('recovering disabled')).toBeTruthy();
  await act(async () => finish({ vault: { state: 'active', setup: { custody: { can_sign: true } } } }));
  expect(screen.getByText('recovering disabled')).toBeTruthy();
  await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
  expect(mocks.getVault).toHaveBeenCalledTimes(3);
});
