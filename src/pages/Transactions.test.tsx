// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { Link, MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { Transactions } from './Transactions';

const { queryTransactions, getPendingTransactions, addError } = vi.hoisted(
  () => ({
    queryTransactions: vi.fn(),
    getPendingTransactions: vi.fn(),
    addError: vi.fn(),
  }),
);

vi.mock('../bindings', () => ({
  commands: { getPendingTransactions },
  events: { syncEvent: { listen: async () => () => undefined } },
}));
vi.mock('@/lib/exportTransactions', () => ({ queryTransactions }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/hooks/useIntersectionObserver', () => ({
  useIntersectionObserver: () => undefined,
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/ReceiveAddress', () => ({ ReceiveAddress: () => null }));
vi.mock('@/components/dialogs/ImportSpendBundleDialog', () => ({
  ImportSpendBundleDialog: () => null,
}));
vi.mock('@/components/TransactionListView', () => ({
  TransactionListView: ({
    transactions,
    pendingTransactions,
  }: {
    transactions: { height: number }[];
    pendingTransactions: unknown[];
  }) => (
    <div>
      Heights {transactions.map((t) => t.height).join(',')} · Pending{' '}
      {pendingTransactions.length}
    </div>
  ),
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(cleanup);

it('keeps the latest results when a previous search finishes last', async () => {
  let finishFirst!: (value: unknown) => void;
  queryTransactions
    .mockReturnValueOnce(
      new Promise((resolve) => {
        finishFirst = resolve;
      }),
    )
    .mockResolvedValueOnce({ transactions: [{ height: 2 }], total: 1 })
    .mockResolvedValueOnce({ transactions: [], total: 0 })
    .mockResolvedValueOnce({
      transactions: [{ height: 2 }, { height: 1 }],
      total: 2,
    });
  getPendingTransactions.mockResolvedValue({ transactions: [{}] });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={['/?search=1']}>
        <Link to='/?search=2'>Second</Link>
        <Link to='/?search=missing'>Missing</Link>
        <Link to='/'>All</Link>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );

  fireEvent.click(screen.getByText('Second'));
  await screen.findByText('Heights 2 · Pending 0');
  await act(async () =>
    finishFirst({ transactions: [{ height: 1 }], total: 1 }),
  );
  expect(screen.getByText('Heights 2 · Pending 0')).toBeDefined();

  fireEvent.click(screen.getByText('Missing'));
  await screen.findByText('Heights · Pending 0');
  expect(
    screen.queryByText('You have not made any transactions yet.'),
  ).toBeNull();

  fireEvent.click(screen.getByText('All'));
  await screen.findByText('Heights 2,1 · Pending 1');
});
