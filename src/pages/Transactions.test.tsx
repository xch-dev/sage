// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  waitFor,
  render,
  screen,
} from '@testing-library/react';
import { Link, MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { Transactions } from './Transactions';

const { getTransactions, getPendingTransactions, addError, exportText } =
  vi.hoisted(() => ({
    getTransactions: vi.fn(),
    getPendingTransactions: vi.fn(),
    addError: vi.fn(),
    exportText: vi.fn(),
  }));

const sync = vi.hoisted(() =>
  vi.fn(
    async (_callback: (event: { payload: { type: string } }) => void) => () =>
      undefined,
  ),
);
const importDialog = vi.hoisted(() =>
  vi.fn((_props: { onSubmitted: () => void }) => null),
);
vi.mock('../bindings', () => ({
  commands: { getTransactions, getPendingTransactions },
  events: { syncEvent: { listen: sync } },
}));
vi.mock('@/lib/exportText', () => ({ exportText }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/hooks/useIntersectionObserver', () => ({
  useIntersectionObserver: () => undefined,
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/ReceiveAddress', () => ({ ReceiveAddress: () => null }));
vi.mock('@/components/dialogs/ImportSpendBundleDialog', () => ({
  ImportSpendBundleDialog: importDialog,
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
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

it('keeps the latest results when a previous search finishes last', async () => {
  let finishFirst!: (value: unknown) => void;
  getTransactions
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

it('exports only the address search committed by the textbox', async () => {
  const address = 'txch1example';
  const deposit = {
    height: 3,
    spent: [],
    timestamp: null,
    created: [
      {
        address,
        coin_id: 'deposit',
        amount: '1',
        asset: { kind: 'token', precision: 12, asset_id: null },
      },
    ],
  };
  getPendingTransactions.mockResolvedValue({ transactions: [] });
  getTransactions.mockImplementation(async ({ find_value }) =>
    find_value === address
      ? { transactions: [deposit], total: 1 }
      : { transactions: [], total: 0 },
  );
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );
  const submitImport = importDialog.mock.calls[0][0].onSubmitted;
  fireEvent.change(screen.getByRole('textbox'), { target: { value: address } });
  const exportButton = screen.getByRole('button', {
    name: 'Export transactions',
  });
  expect(exportButton).toHaveProperty('disabled', true);
  await screen.findByText('Heights 3 · Pending 0');
  expect(getTransactions).toHaveBeenCalledTimes(2);
  fireEvent.click(screen.getByRole('button', { name: 'Export transactions' }));
  await waitFor(() => expect(exportText).toHaveBeenCalledOnce());
  expect(getTransactions).toHaveBeenLastCalledWith(
    expect.objectContaining({ find_value: address, offset: 0, limit: 1000000 }),
  );
  expect(exportText.mock.calls[0][0]).toContain(`,${address},deposit,`);

  // A dialog opened before editing the filter may finish after the search.
  await act(async () => submitImport());
  expect(getTransactions).toHaveBeenLastCalledWith(
    expect.objectContaining({ find_value: address }),
  );
});

it('renders the first result during sync and combines outstanding refreshes', async () => {
  let finish!: (value: unknown) => void;
  getTransactions
    .mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    )
    .mockReturnValue(new Promise(() => undefined));
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={['/?search=2']}>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );
  const notify = sync.mock.calls[0][0];
  for (let i = 0; i < 3; i++) notify({ payload: { type: 'coin_state' } });
  await act(async () => finish({ transactions: [{ height: 2 }], total: 1 }));
  expect(getTransactions).toHaveBeenCalledTimes(2);
  expect(screen.getByText('Heights 2 · Pending 0')).toBeDefined();
});
