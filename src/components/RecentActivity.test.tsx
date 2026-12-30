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

it('says when a transaction happened once its block has a time', async () => {
  await show(
    [],
    [
      {
        height: 7,
        // The middle of 2026, which is the same year in every time zone.
        timestamp: 1_782_000_000,
        spent: [],
        created: [coin(xch, 1e12)],
      },
    ],
  );
  const { textContent } = await screen.findByRole('listitem');
  expect(textContent).toContain('2026');
  expect(textContent).not.toContain('Block');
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
        summary: { partial: { is_verified: true, coin_id: null, fills: [] } },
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

it('knows the coins of an offer that was partly filled and cancelled', async () => {
  const external = (coin_id: string, amount: number) => ({
    ...coin(cat, amount),
    coin_id,
    address_kind: 'external',
  });
  const [first, last] = [external('first', 300), external('last', 200)];
  const block = (height: number, spent: unknown[], created: unknown[]) => ({
    height,
    timestamp: null,
    spent,
    created,
  });
  host.getOffers.mockResolvedValue({
    offers: [
      {
        offer_id: 'first',
        summary: {
          partial: {
            is_verified: true,
            coin_id: null,
            claw_back_coin_id: 'last',
            fills: [{ coin_id: 'first' }],
            total_offered_amount: 300,
            filled_offered_amount: 100,
          },
        },
      },
      {
        offer_id: 'new',
        summary: {
          partial: { is_verified: true, coin_id: 'new', fills: [] },
        },
      },
    ],
  });
  await show(
    [
      {
        transaction_id: 'a',
        spent: [coin(cat, 50)],
        created: [external('new', 50)],
      },
    ],
    [
      block(9, [last], [coin(cat, 200)]),
      block(8, [first], [last, coin(xch, 1e12)]),
    ],
  );
  const rows = await screen.findAllByRole('listitem');
  expect(rows.map((row) => row.textContent)).toEqual([
    'Moved within this walletWaiting to confirm',
    'Moved within this walletBlock 9',
    'Sent and receivedBlock 8−0.1 DUSD+1 TXCH',
  ]);
});

it('asks for offers when the only external coin was spent', async () => {
  host.getOffers.mockResolvedValue({ offers: [] });
  await show(
    [],
    [
      {
        height: 7,
        timestamp: null,
        spent: [{ ...coin(cat, 300), coin_id: 'x', address_kind: 'external' }],
        created: [],
      },
    ],
  );
  await screen.findByText('Block 7');
  expect(host.getOffers).toHaveBeenCalledOnce();
});

it("isn't overwritten by an older, slower request", async () => {
  let finish: (offers: unknown) => void = () => undefined;
  host.getOffers.mockReturnValue(
    new Promise((resolve) => {
      finish = resolve;
    }),
  );
  const pending = {
    transaction_id: 'a',
    spent: [coin(xch, 1e12)],
    created: [{ ...coin(xch, 1e12), coin_id: 'x', address_kind: 'external' }],
  };
  await show([pending], []);
  await waitFor(() => expect(host.getOffers).toHaveBeenCalled());

  host.getPendingTransactions.mockResolvedValue({ transactions: [] });
  await act(async () =>
    host.sync.current?.({ payload: { type: 'transaction_failed' } }),
  );
  await screen.findByText(/^Nothing yet/);
  await act(async () => finish({ offers: [] }));
  expect(screen.queryByText('Waiting to confirm')).toBeNull();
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
