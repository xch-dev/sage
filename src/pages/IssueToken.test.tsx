// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  render,
  screen,
  fireEvent,
  waitFor,
} from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { clearFeeRates } from '@/lib/fees';
import IssueToken from './IssueToken';

const mocks = vi.hoisted(() => ({
  issueCat: vi.fn(),
  getFeeRate: vi.fn(),
  isTransactionDisabled: false,
  selectable_balance: '1000000000000' as string | number,
}));
vi.mock('@/bindings', () => ({ commands: mocks }));
vi.mock('@/state', () => ({
  useWalletState: () => ({
    sync: {
      unit: { ticker: 'TXCH', precision: 12 },
      selectable_balance: mocks.selectable_balance,
    },
  }),
}));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => mocks }));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/ConfirmationDialog', () => ({
  default: ({
    response,
    additionalData,
  }: {
    response: unknown;
    additionalData?: { title: string };
  }) => (response ? additionalData?.title : null),
}));
vi.mock('@/components/confirmations/TokenConfirmation', () => ({
  TokenConfirmation: () => null,
}));

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe = vi.fn();
      unobserve = vi.fn();
      disconnect = vi.fn();
    },
  );
  i18n.loadAndActivate({ locale: 'en', messages: {} });
  mocks.isTransactionDisabled = false;
  mocks.selectable_balance = '1000000000000';
  mocks.getFeeRate.mockResolvedValue({ tiers: [], fee_per_cost: 5 });
  mocks.issueCat.mockResolvedValue({});
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  clearFeeRates();
  localStorage.clear();
  vi.resetAllMocks();
});

function deferred() {
  let resolve!: (value: unknown) => void;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function mount() {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <IssueToken />
      </MemoryRouter>
    </I18nProvider>,
  );
  return screen.getByRole('button', { name: 'Issue Token' });
}
function fill(amount = '1') {
  for (const [label, value] of [
    ['Name', ' Test '],
    ['Ticker', 'TST'],
    ['Amount', amount],
  ]) {
    fireEvent.change(screen.getByLabelText(label), { target: { value } });
  }
}

it('identifies missing fields, whitespace and nonpositive supply before preparation', async () => {
  const button = mount();
  fireEvent.click(button);
  await screen.findByText('Name is required');
  screen.getByText('Ticker is required');
  fill('0');
  fireEvent.change(screen.getByLabelText('Name'), { target: { value: ' ' } });
  fireEvent.click(button);
  await screen.findByText('Amount must be greater than 0');
  screen.getByText('Name is required');
  expect(mocks.issueCat).not.toHaveBeenCalled();
});

it('keeps the form busy through fee lookup and preparation, then opens confirmation only', async () => {
  const rates = deferred();
  const tx = deferred();
  mocks.getFeeRate.mockReturnValue(rates.promise);
  mocks.issueCat.mockReturnValue(tx.promise);
  const button = mount();
  fill('1.234');
  fireEvent.click(button);
  await screen.findByText('Preparing transaction…');
  expect(button.matches(':disabled')).toBe(true);
  expect(mocks.issueCat).not.toHaveBeenCalled();
  rates.resolve({ tiers: [], fee_per_cost: 5 });
  await waitFor(() =>
    expect(mocks.issueCat).toHaveBeenCalledWith({
      name: 'Test',
      ticker: 'TST',
      amount: '1234',
      revocable: false,
      fee: '0',
      fee_per_cost: 5,
      auto_submit: false,
    }),
  );
  fireEvent.click(button);
  expect(mocks.issueCat).toHaveBeenCalledTimes(1);
  tx.resolve({});
  await screen.findByText('Token Details');
});

it.each([0, '0'])(
  'shows funding guidance for a balance of %j and lets the wallet check it',
  async (balance) => {
    mocks.selectable_balance = balance;
    mocks.issueCat.mockRejectedValueOnce({
      kind: 'wallet',
      reason: 'Insufficient funds',
    });
    const button = mount();
    screen.getByText(/spendable TXCH/);
    fill();
    fireEvent.click(button);
    await screen.findByText('Insufficient funds');
    expect(button.matches(':disabled')).toBe(false);
  },
);

it('explains the restriction even on a direct visit with a read-only wallet', () => {
  mocks.isTransactionDisabled = true;
  const button = mount();
  screen.getByText(/signing keys/);
  expect(button.matches(':disabled')).toBe(true);
  fireEvent.click(button);
  expect(mocks.issueCat).not.toHaveBeenCalled();
});

it('reports expired access and unexpected failures and retries with the upgraded fee', async () => {
  localStorage.setItem('defaultFee', JSON.stringify({ fee: '0.0001' }));
  mocks.issueCat
    .mockRejectedValueOnce({ kind: 'unauthorized' })
    .mockRejectedValueOnce('unexpected');
  const button = mount();
  fill();
  fireEvent.click(button);
  await screen.findByText(/Reopen your wallet/);
  fireEvent.click(button);
  await screen.findByText(/Could not prepare/);
  fireEvent.click(button);
  await screen.findByText('Token Details');
  expect(mocks.issueCat).toHaveBeenLastCalledWith(
    expect.objectContaining({ fee: '100000000', fee_per_cost: null }),
  );
});

it('keeps the entered values when fee lookup fails and retries the estimate', async () => {
  mocks.getFeeRate.mockRejectedValue({
    kind: 'api',
    reason: 'Fee estimate unavailable',
  });
  const button = mount();
  fill();
  fireEvent.click(button);
  await screen.findByText('Fee estimate unavailable');
  expect(mocks.issueCat).not.toHaveBeenCalled();
  mocks.getFeeRate.mockResolvedValue({ tiers: [], fee_per_cost: 5 });
  fireEvent.click(button);
  await screen.findByText('Token Details');
  expect(screen.queryByText('Fee estimate unavailable')).toBeNull();
});
