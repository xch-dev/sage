// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { ReceiveDialog } from './ReceiveDialog';

const sync = vi.hoisted(() => ({
  receive_address: '',
  unit: { ticker: 'TXCH' },
}));

vi.mock('@/state', () => ({ useWalletState: () => ({ sync }) }));
vi.mock('@/components/AddressCard', () => ({
  AddressCard: ({ address }: { address: string }) => <p>Card: {address}</p>,
}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(cleanup);

function open(address: string) {
  sync.receive_address = address;
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <ReceiveDialog open onOpenChange={vi.fn()} />
      </MemoryRouter>
    </I18nProvider>,
  );
}

it("offers the wallet's address", () => {
  open('txch1mine');
  expect(screen.getByText('Card: txch1mine')).toBeTruthy();
});

it.each(['', 'Unknown'])(
  'never offers %j as an address before there is one',
  (address) => {
    open(address);
    expect(screen.queryByText(/^Card/)).toBeNull();
    expect(screen.getByRole('status').textContent).toBe(
      'Connecting to wallet...',
    );
  },
);
