// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import Login from './Login';

const { getWallets } = vi.hoisted(() => ({ getWallets: vi.fn() }));

vi.mock('@/bindings', () => ({
  commands: { getWallets, getWallet: async () => ({ wallet: null }) },
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/hooks/useKeys', () => ({ useKeys: () => () => undefined }));
vi.mock('@/contexts/UpdateContext', () => ({
  useUpdates: () => ({ update: null }),
}));
vi.mock('@/components/SafeAreaView', () => ({
  default: ({ children }: { children: React.ReactNode }) => children,
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/AddWalletChoices', () => ({
  AddWalletChoices: () => <p>Ways to add a wallet</p>,
}));
vi.mock('@/components/WalletCard', () => ({
  WalletCard: ({ info }: { info: { name: string } }) => <p>{info.name}</p>,
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(cleanup);

function open(wallets: unknown[]) {
  getWallets.mockResolvedValue({ wallets });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <Login />
      </MemoryRouter>
    </I18nProvider>,
  );
}

it('lists the wallets', async () => {
  open([
    { name: 'Spending', fingerprint: 1 },
    { name: 'Savings', fingerprint: 2 },
  ]);
  expect(await screen.findByText('Spending')).toBeTruthy();
  expect(screen.getByText('Savings')).toBeTruthy();
  expect(screen.queryByText('Ways to add a wallet')).toBeNull();
});

it('starts someone with no wallets on adding one', async () => {
  open([]);
  expect(await screen.findByText('Ways to add a wallet')).toBeTruthy();
});
