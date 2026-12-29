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
    isLoading,
  }: {
    transactions: { height: number }[];
    pendingTransactions: unknown[];
    isLoading: boolean;
  }) =>
    isLoading ? (
      <div>Loading history</div>
    ) : (
      <div>
        Heights {transactions.map((t) => t.height).join(',')} · Pending{' '}
        {pendingTransactions.length}
      </div>
    ),
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(() => {
  cleanup();
  getTransactions.mockReset();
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

it('removes the previous history and page count when the next filter fails', async () => {
  let fail!: (error: unknown) => void;
  getPendingTransactions.mockResolvedValue({ transactions: [{}] });
  getTransactions
    .mockResolvedValueOnce({ transactions: [{ height: 1 }], total: 21 })
    .mockReturnValueOnce(
      new Promise((_, reject) => {
        fail = reject;
      }),
    )
    .mockResolvedValueOnce({ transactions: [{ height: 2 }], total: 1 })
    .mockRejectedValueOnce({ kind: 'api', reason: 'Refresh failed' });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <Link to='/?search=2'>Filter</Link>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );

  await screen.findByText('Heights 1 · Pending 1');
  const next = () => screen.getByRole('button', { name: 'Go to next page' });
  expect(next()).toHaveProperty('disabled', false);
  fireEvent.click(screen.getByText('Filter'));
  expect(screen.getByText('Loading history')).toBeDefined();
  expect(next()).toHaveProperty('disabled', true);
  await act(async () => fail({ kind: 'api', reason: 'Search failed' }));
  expect(screen.queryByText('Heights 1 · Pending 1')).toBeNull();
  expect(next()).toHaveProperty('disabled', true);
  expect(
    screen.getByRole('button', { name: 'Export transactions' }),
  ).toHaveProperty('disabled', true);

  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  await screen.findByText('Heights 2 · Pending 0');
  expect(getTransactions).toHaveBeenLastCalledWith(
    expect.objectContaining({ find_value: '2' }),
  );

  // A failed background refresh can keep the result for the same query.
  const notify = sync.mock.calls[sync.mock.calls.length - 1][0];
  await act(async () => notify({ payload: { type: 'coin_state' } }));
  expect(addError).toHaveBeenLastCalledWith(
    expect.objectContaining({ reason: 'Refresh failed' }),
  );
  expect(screen.getByText('Heights 2 · Pending 0')).toBeDefined();
});

it('keeps a submitted search if Next is clicked before navigation renders', async () => {
  getTransactions
    .mockResolvedValueOnce({ transactions: [{ height: 1 }], total: 21 })
    .mockResolvedValue({ transactions: [{ height: 2 }], total: 1 });
  getPendingTransactions.mockResolvedValue({ transactions: [] });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );
  await screen.findByText('Heights 1 · Pending 0');
  const next = screen.getByRole('button', { name: 'Go to next page' });
  expect(next).toHaveProperty('disabled', false);
  vi.useFakeTimers();
  try {
    fireEvent.change(screen.getByRole('textbox'), { target: { value: '2' } });
    await act(async () => {
      vi.advanceTimersByTime(400);
      fireEvent.click(next);
    });
  } finally {
    vi.useRealTimers();
  }
  expect(getTransactions).toHaveBeenCalledTimes(2);
  expect(getTransactions).toHaveBeenLastCalledWith(
    expect.objectContaining({ find_value: '2', offset: 0 }),
  );
  expect(
    screen.getByRole('button', { name: 'Export transactions' }),
  ).toHaveProperty('disabled', false);
});

it('treats a whitespace-only search link as unfiltered history', async () => {
  getTransactions.mockResolvedValue({
    transactions: [{ height: 1 }],
    total: 1,
  });
  getPendingTransactions.mockResolvedValue({ transactions: [{}] });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={['/?search=+++']}>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );
  await screen.findByText(/Heights 1/);
  expect(getTransactions).toHaveBeenCalledWith(
    expect.objectContaining({ find_value: null }),
  );
  expect(screen.getByText('Heights 1 · Pending 1')).toBeDefined();
  expect(
    screen.getByRole('button', { name: 'Export transactions' }),
  ).toHaveProperty('disabled', false);
});

it('discards an interrupted search when returning through the sidebar', async () => {
  getTransactions.mockResolvedValue({
    transactions: [{ height: 1 }],
    total: 21,
  });
  getPendingTransactions.mockResolvedValue({ transactions: [{}] });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={['/?search=1']}>
        <Link to='/'>Transactions</Link>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );
  await screen.findByText('Heights 1 · Pending 0');
  vi.useFakeTimers();
  try {
    fireEvent.change(screen.getByRole('textbox'), { target: { value: '2' } });
    await act(async () => {
      vi.advanceTimersByTime(400);
      fireEvent.click(screen.getByText('Transactions'));
    });
  } finally {
    vi.useRealTimers();
  }
  await screen.findByText('Heights 1 · Pending 1');
  fireEvent.click(screen.getByRole('button', { name: 'Go to next page' }));
  await waitFor(() => expect(getTransactions).toHaveBeenCalledTimes(3));
  expect(getTransactions).toHaveBeenLastCalledWith(
    expect.objectContaining({ find_value: null, offset: 10 }),
  );
});

it('keeps the same page selector mounted while fetching a different page', async () => {
  getTransactions
    .mockResolvedValueOnce({ transactions: [{ height: 1 }], total: 21 })
    .mockReturnValueOnce(new Promise(() => undefined));
  getPendingTransactions.mockResolvedValue({ transactions: [] });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <Transactions />
      </MemoryRouter>
    </I18nProvider>,
  );
  await screen.findByText('Heights 1 · Pending 0');
  const selector = screen.getByLabelText('Current page 1 of 3');
  fireEvent.click(screen.getByRole('button', { name: 'Go to next page' }));
  await screen.findByText('Loading history');
  expect(document.body.contains(selector)).toBe(true);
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
  const exportButton = screen.getByRole('button', {
    name: 'Export transactions',
  });
  await waitFor(() => expect(exportButton).toHaveProperty('disabled', false));
  fireEvent.change(screen.getByRole('textbox'), { target: { value: address } });
  expect(exportButton).toHaveProperty('disabled', true);
  fireEvent.click(exportButton);
  expect(getTransactions).toHaveBeenCalledTimes(1);
  await screen.findByText('Heights 3 · Pending 0');
  expect(getTransactions).toHaveBeenCalledTimes(2);
  expect(exportButton).toHaveProperty('disabled', false);
  fireEvent.click(exportButton);
  await waitFor(() => expect(exportText).toHaveBeenCalledOnce());
  expect(getTransactions).toHaveBeenLastCalledWith(
    expect.objectContaining({ find_value: address, offset: 0, limit: 1000000 }),
  );
  expect(exportText.mock.calls[0][0]).toContain(`,${address},deposit,`);

  // A dialog opened before editing the filter may finish after the search.
  getTransactions.mockClear();
  await act(async () => submitImport());
  expect(getTransactions).toHaveBeenCalledTimes(1);
  expect(getTransactions).toHaveBeenLastCalledWith(
    expect.objectContaining({ find_value: address, offset: 0, limit: 10 }),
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
