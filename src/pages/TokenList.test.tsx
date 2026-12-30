// @vitest-environment jsdom

import { TooltipProvider } from '@/components/ui/tooltip';
import { TOKEN_VIEW_MODE_STORAGE_KEY } from '@/hooks/useTokenParams';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { ReactNode } from 'react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { TokenList } from './TokenList';

const token = (
  asset_id: string | null,
  name: string,
  balance: number,
  visible = true,
) => ({ asset_id, name, ticker: name, precision: 0, balance, visible });

// What one of each is worth. The price of Mystery isn't known.
const prices = vi.hoisted(
  () =>
    new Map<string | null, number>([
      [null, 2],
      ['a', 3],
      ['hidden', 100],
    ]),
);

const access = vi.hoisted(() => ({
  isReadOnly: false,
  isWatchOnly: false,
  isVault: false,
}));

vi.mock('@/bindings', () => ({
  commands: {
    getToken: async () => ({ token: token(null, 'TXCH', 10) }),
    getCats: async () => ({
      cats: [
        token('a', 'Dollar', 5),
        token('b', 'Mystery', 7),
        token('hidden', 'Spam', 9, false),
        token('empty', 'Empty', 0),
      ],
    }),
  },
  events: { syncEvent: { listen: async () => vi.fn() } },
}));
vi.mock('@/hooks/usePrices', () => ({
  usePrices: () => ({
    fiatCurrency: 'USD',
    getPriceInFiat: (id: string | null) => prices.get(id) ?? 0,
    getBalanceInFiat: (id: string | null, balance: string) =>
      (Number(balance) * (prices.get(id) ?? 0)).toFixed(2),
  }),
}));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/hooks/useNetwork', () => ({ useNetwork: () => ({}) }));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { synced_coins: 1, total_coins: 1 } }),
}));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => access }));
vi.mock('@/components/Header', () => ({
  default: ({ title }: { title: ReactNode }) => <h1>{title}</h1>,
}));
vi.mock('@/components/dialogs/ReceiveDialog', () => ({
  ReceiveDialog: ({ open }: { open: boolean }) =>
    open ? <p>Receive dialog</p> : null,
}));
vi.mock('@/components/RecentActivity', () => ({ RecentActivity: () => null }));
vi.mock('@/components/TokenGridView', () => ({
  TokenGridView: () => <div>Grid</div>,
}));

const { exportTokens } = vi.hoisted(() => ({ exportTokens: vi.fn() }));
vi.mock('@/lib/exportTokens', () => ({ exportTokens }));

i18n.loadAndActivate({ locale: 'en-US', messages: {} });

afterEach(() => {
  cleanup();
  localStorage.clear();
});

function mount() {
  render(
    <I18nProvider i18n={i18n}>
      <TooltipProvider>
        <MemoryRouter>
          <Routes>
            <Route path='/' element={<TokenList />} />
            <Route path='/wallet/send/xch' element={<p>Send page</p>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </I18nProvider>,
  );
}

it("adds up what the tokens that aren't hidden are worth", async () => {
  mount();
  expect(
    (await screen.findByText(/^About/)).textContent?.replace(/\s+/g, ' '),
  ).toBe('About $35.00 with all tokens');
});

it('lists the tokens in rows, without a value for one with no known price', async () => {
  mount();
  const rows = (await screen.findAllByRole('listitem')).map(
    (row) => row.textContent,
  );
  expect(rows).toHaveLength(3);
  expect(rows[1]).toContain('$15.00');
  expect(rows[2]).toContain('Mystery');
  expect(rows[2]).not.toContain('$');
});

it('keeps the grid for someone who chose it', async () => {
  localStorage.setItem(TOKEN_VIEW_MODE_STORAGE_KEY, JSON.stringify('grid'));
  mount();
  expect(await screen.findByText('Grid')).toBeTruthy();
  expect(screen.queryByRole('list', { name: 'Token list' })).toBeNull();
});

it('opens receiving and sending', async () => {
  mount();
  expect(screen.queryByText('Receive dialog')).toBeNull();
  fireEvent.click(await screen.findByRole('button', { name: 'Receive' }));
  expect(screen.getByText('Receive dialog')).toBeTruthy();

  fireEvent.click(screen.getByRole('button', { name: 'Send' }));
  expect(screen.getByText('Send page')).toBeTruthy();
});

it('finds a token, and closes the search again', async () => {
  mount();
  fireEvent.click(await screen.findByRole('button', { name: 'Search tokens' }));
  const search = screen.getByPlaceholderText('Search tokens...');
  expect(document.activeElement).toBe(search);
  fireEvent.change(search, { target: { value: 'Myst' } });
  // XCH is always listed.
  await vi.waitFor(() =>
    expect(screen.getAllByRole('listitem')).toHaveLength(2),
  );
  expect(screen.queryByText('Dollar')).toBeNull();

  fireEvent.keyDown(search, { key: 'Escape' });
  await vi.waitFor(() =>
    expect(screen.getAllByRole('listitem')).toHaveLength(3),
  );
  expect(document.activeElement).toBe(
    screen.getByRole('button', { name: 'Search tokens' }),
  );
});

it.each([
  [{ isReadOnly: false, isWatchOnly: false }, 'Wallet'],
  [{ isReadOnly: true, isWatchOnly: false }, 'WalletCold'],
  [{ isReadOnly: true, isWatchOnly: true }, 'WalletWatch Only'],
  [{ isReadOnly: false, isWatchOnly: false, isVault: true }, 'WalletVault'],
])('marks a wallet that is %o', async (kind, title) => {
  Object.assign(access, kind);
  mount();
  await screen.findAllByRole('listitem');
  expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(title);
  Object.assign(access, {
    isReadOnly: false,
    isWatchOnly: false,
    isVault: false,
  });
});

it('changes what the list shows from its menu', async () => {
  mount();
  await screen.findAllByRole('listitem');
  const names = () =>
    screen
      .getAllByRole('listitem')
      .map(
        (row) => /TXCH|Dollar|Mystery|Spam|Empty/.exec(row.textContent)?.[0],
      );
  const choose = async (name: RegExp) => {
    fireEvent.keyDown(screen.getByRole('button', { name: 'View options' }), {
      key: 'Enter',
    });
    fireEvent.click(await screen.findByRole('menuitem', { name }));
  };
  expect(names()).toEqual(['TXCH', 'Dollar', 'Mystery']);

  await choose(/^Reveal Hidden/);
  expect(names()).toEqual(['TXCH', 'Dollar', 'Mystery', 'Spam']);

  await choose(/^Show Zero Balance/);
  expect(names()).toEqual(['TXCH', 'Dollar', 'Empty', 'Mystery', 'Spam']);

  await choose(/^Sort by Balance/);
  expect(names()).toEqual(['TXCH', 'Dollar', 'Mystery', 'Empty', 'Spam']);

  await choose(/^Export/);
  expect(
    exportTokens.mock.calls[0][0].map(({ name }: { name: string }) => name),
  ).toEqual(names());

  await choose(/^Switch to Grid/);
  expect(screen.getByText('Grid')).toBeTruthy();
});
