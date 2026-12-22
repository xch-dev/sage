// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { RecentActivity } from './RecentActivity';

const host = vi.hoisted(() => ({
  getPendingTransactions: vi.fn(),
  getTransactions: vi.fn(),
  getOffers: vi.fn(),
  sync: { current: undefined as ((event: unknown) => void) | undefined },
}));

vi.mock('@/bindings', () => ({
  commands: host,
  events: {
    syncEvent: {
      listen: async (listener: (event: unknown) => void) => {
        host.sync.current = listener;
        return () => undefined;
      },
    },
  },
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));

i18n.loadAndActivate({ locale: 'en-US', messages: {} });

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

const xch = { asset_id: null, kind: 'token', ticker: 'TXCH', precision: 12 };
const cat = { asset_id: 'ca', kind: 'token', ticker: 'DUSD', precision: 3 };
const nft = { asset_id: 'nft1', kind: 'nft', name: 'Painting' };
const coin = (asset: unknown, amount: number) => ({ asset, amount });

async function show(pending: unknown[], transactions: unknown[]) {
  host.getPendingTransactions.mockResolvedValue({ transactions: pending });
  host.getTransactions.mockResolvedValue({ transactions });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <RecentActivity />
      </MemoryRouter>
    </I18nProvider>,
  );
}

it('shows pending transactions first, then where each confirmed one leads', async () => {
  await show(
    [{ transaction_id: 'a', spent: [coin(xch, 5e12)], created: [] }],
    [
      {
        height: 7,
        timestamp: null,
        spent: [coin(xch, 1e12)],
        created: [coin(cat, 2000), coin(nft, 1)],
      },
    ],
  );
  const [pending, confirmed] = await screen.findAllByRole('listitem');

  expect(pending.textContent).toBe('SentWaiting to confirm−5 TXCH');
  expect(confirmed.textContent).toBe(
    'Sent and receivedBlock 7+2 DUSD+ Paintingand 1 more',
  );
  expect(within(confirmed).getByRole('link').getAttribute('href')).toBe(
    '/transactions/7',
  );
});

it('keeps to the latest few', async () => {
  await show(
    [{ transaction_id: 'a', spent: [coin(xch, 5e12)], created: [] }],
    [5, 4, 3, 2, 1].map((height) => ({
      height,
      timestamp: null,
      spent: [],
      created: [coin(xch, 1e12)],
    })),
  );
  expect(await screen.findAllByRole('listitem')).toHaveLength(5);
  expect(screen.getByText('Block 5')).toBeTruthy();
  expect(screen.queryByText('Block 1')).toBeNull();
});

it("doesn't call making a partial offer a send", async () => {
  host.getOffers.mockResolvedValue({
    offers: [
      {
        offer_id: 'locked',
        summary: { partial: { coin_id: null, fills: [] } },
      },
    ],
  });
  await show(
    [],
    [
      {
        height: 7,
        timestamp: null,
        spent: [coin(cat, 1000)],
        created: [
          { ...coin(cat, 300), coin_id: 'locked', address_kind: 'external' },
          coin(cat, 700),
        ],
      },
      {
        height: 6,
        timestamp: null,
        spent: [
          { ...coin(xch, 2e12), coin_id: 'sent', address_kind: 'external' },
        ],
        created: [],
      },
    ],
  );
  const rows = await screen.findAllByRole('listitem');
  expect(rows.map((row) => row.textContent)).toEqual([
    'Moved within this walletBlock 7',
    'No change to this walletBlock 6',
  ]);
  expect(host.getOffers).toHaveBeenCalledWith({ kind: 'partial' });
});

it('only asks for offers when it needs them, and follows the sync', async () => {
  await show([], []);
  await screen.findByText(/^Nothing yet/);

  host.getTransactions.mockResolvedValue({
    transactions: [
      { height: 9, timestamp: null, spent: [], created: [coin(xch, 1e12)] },
    ],
  });
  await act(async () =>
    host.sync.current?.({ payload: { type: 'coin_state' } }),
  );
  await waitFor(() => expect(screen.getByText('Block 9')).toBeTruthy());
  expect(host.getOffers).not.toHaveBeenCalled();
});

it('says so when nothing has happened yet', async () => {
  await show([], []);
  expect(await screen.findByText(/^Nothing yet/)).toBeTruthy();
});
