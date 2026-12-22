// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { RecentActivity } from './RecentActivity';

const host = vi.hoisted(() => ({
  getPendingTransactions: vi.fn(),
  getTransactions: vi.fn(),
}));

vi.mock('@/bindings', () => ({
  commands: host,
  events: { syncEvent: { listen: async () => () => undefined } },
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

it('says so when nothing has happened yet', async () => {
  await show([], []);
  expect(await screen.findByText(/^Nothing yet/)).toBeTruthy();
});
