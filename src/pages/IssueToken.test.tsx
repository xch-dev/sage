// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  render,
  screen,
  fireEvent,
  waitFor,
} from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { clearFeeRates } from '@/lib/fees';
import { TooltipProvider } from '@/components/ui/tooltip';
import { TokenList } from './TokenList';
import IssueToken from './IssueToken';

const mocks = vi.hoisted(() => ({
  issueCat: vi.fn(),
  signCoinSpends: vi.fn(),
  submitTransaction: vi.fn(),
  promptIfEnabled: vi.fn(),
  getFeeRate: vi.fn(),
  addError: vi.fn(),
  isReadOnly: false,
  allowUnsigned: false,
  isTransactionDisabled: false,
  selectable_balance: '1000000000000' as string | number,
}));
vi.mock('@/bindings', () => ({
  commands: {
    ...mocks,
    getToken: async () => ({ token: null }),
    getCats: async () => ({ cats: [] }),
  },
  events: { syncEvent: { listen: async () => vi.fn() } },
}));
vi.mock('@/hooks/usePrices', () => ({ usePrices: () => ({}) }));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: mocks.addError }),
}));
vi.mock('@/components/TokenOptions', () => ({ TokenOptions: () => null }));
vi.mock('@/components/TokenGridView', () => ({ TokenGridView: () => null }));
vi.mock('@/components/TokenListView', () => ({ TokenListView: () => null }));
vi.mock('@/components/ReceiveAddress', () => ({ ReceiveAddress: () => null }));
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
vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));
vi.mock('@/hooks/useBiometric', () => ({ useBiometric: () => mocks }));
const transaction = { summary: { fee: 0, inputs: [] }, coin_spends: [] };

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
  mocks.isReadOnly = false;
  mocks.allowUnsigned = false;
  mocks.isTransactionDisabled = false;
  mocks.selectable_balance = '1000000000000';
  mocks.getFeeRate.mockResolvedValue({ tiers: [], fee_per_cost: 5 });
  mocks.issueCat.mockResolvedValue(transaction);
  mocks.promptIfEnabled.mockResolvedValue(true);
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
      <TooltipProvider>
        <MemoryRouter>
          <Routes>
            <Route path='/' element={<IssueToken />} />
            <Route path='/wallet' element={<div>Assets</div>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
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
      multi_issuance: false,
      fee: '0',
      fee_per_cost: 5,
      auto_submit: false,
    }),
  );
  fireEvent.click(button);
  // A late input event must not change the details of the pending request.
  fireEvent.change(screen.getByLabelText('Name'), {
    target: { value: 'Changed' },
  });
  expect(mocks.issueCat).toHaveBeenCalledTimes(1);
  tx.resolve(transaction);
  await screen.findByText('Token Details');
  screen.getByText('Test');
  screen.getByText('1.234 TST');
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

it.each([true, false])(
  'explains or opens issuance from Assets (disabled %s)',
  async (disabled) => {
    mocks.isTransactionDisabled = disabled;
    render(
      <I18nProvider i18n={i18n}>
        <TooltipProvider>
          <MemoryRouter initialEntries={['/wallet']}>
            <Routes>
              <Route path='/wallet' element={<TokenList />} />
              <Route path='/wallet/issue-token' element={<IssueToken />} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </I18nProvider>,
    );
    const entry = screen.getByRole('button', { name: 'Issue new token' });
    expect(entry.matches(':disabled')).toBe(disabled);
    expect(Boolean(screen.queryByText(/signing keys/))).toBe(disabled);
    await act(async () => {
      fireEvent.click(entry);
    });
    expect(Boolean(screen.queryByLabelText('Name'))).toBe(!disabled);
  },
);

it('abandons preparation if the page closes during fee lookup', async () => {
  const rates = deferred();
  mocks.getFeeRate.mockReturnValue(rates.promise);
  const button = mount();
  fill();
  fireEvent.click(button);
  await screen.findByText('Preparing transaction…');
  cleanup();
  await act(async () => rates.resolve({ tiers: [], fee_per_cost: 5 }));
  expect(mocks.issueCat).not.toHaveBeenCalled();
});

it('shows the exact submitted details and refreshes them after cancellation', async () => {
  const button = mount();
  fill('0.001');
  fireEvent.click(button);
  await screen.findByText('0.001 TST');
  screen.getByText('Test');
  screen.getByText('No');
  fireEvent.click(screen.getByText('Cancel'));
  fill('9007199254740991.123');
  fireEvent.change(screen.getByLabelText('Name'), {
    target: { value: 'Next' },
  });
  fireEvent.click(screen.getByRole('switch', { name: 'Revocable CAT' }));
  fireEvent.click(button);
  await screen.findByText('9007199254740991.123 TST');
  expect(mocks.issueCat).toHaveBeenNthCalledWith(
    2,
    expect.objectContaining({
      name: 'Next',
      amount: '9007199254740991123',
      revocable: true,
    }),
  );
  screen.getByText('Next');
  screen.getByText('Yes');
  expect(screen.queryByText('Test')).toBeNull();
});

it('issues a multi-issuance token only when the switch is on, and says so', async () => {
  const button = mount();
  fill();
  expect(screen.queryByText(/supply will not be fixed/)).toBeNull();
  fireEvent.click(screen.getByRole('switch', { name: 'Multi-issuance' }));
  screen.getByText(/supply will not be fixed/);
  fireEvent.click(button);
  await screen.findByText('Token Details');
  screen.getByText(/able to issue more of this token later/);
  expect(mocks.issueCat).toHaveBeenCalledWith(
    expect.objectContaining({ multi_issuance: true, revocable: false }),
  );
});

it('associates the custom fee input with its label', () => {
  mount();
  fireEvent.click(screen.getByRole('button', { name: 'Enter a custom fee' }));
  expect(screen.getByLabelText('Network Fee')).toBe(
    screen.getByLabelText('Network fee amount'),
  );
});

it('does not reuse a late signature after cancelling and preparing a new token', async () => {
  const signature = deferred();
  mocks.signCoinSpends.mockReturnValueOnce(signature.promise);
  const button = mount();
  fill();
  fireEvent.click(button);
  await screen.findByText('Token Details');
  fireEvent.mouseDown(screen.getByRole('tab', { name: 'JSON' }), { button: 0 });
  fireEvent.click(await screen.findByText('Sign Transaction'));
  await waitFor(() => expect(mocks.signCoinSpends).toHaveBeenCalledTimes(1));
  fireEvent.click(screen.getByText('Cancel'));
  fill('2');
  fireEvent.click(button);
  await screen.findByRole('dialog');
  await act(async () =>
    signature.resolve({ spend_bundle: { aggregated_signature: 'old' } }),
  );
  fireEvent.mouseDown(screen.getByRole('tab', { name: 'JSON' }), { button: 0 });
  expect(screen.queryByText('Signed')).toBeNull();
  screen.getByText('Sign Transaction');
  expect(mocks.submitTransaction).not.toHaveBeenCalled();
});

it('does not submit after cancellation during signing', async () => {
  const signature = deferred();
  mocks.signCoinSpends.mockReturnValueOnce(signature.promise);
  const button = mount();
  fill();
  fireEvent.click(button);
  fireEvent.click(await screen.findByText('Submit'));
  await waitFor(() => expect(mocks.signCoinSpends).toHaveBeenCalledTimes(1));
  fireEvent.click(screen.getByText('Cancel'));
  await act(async () =>
    signature.resolve({ spend_bundle: { aggregated_signature: 'old' } }),
  );
  expect(mocks.submitTransaction).not.toHaveBeenCalled();
});

it('requires approval and submits once on a successful retry', async () => {
  mocks.promptIfEnabled.mockResolvedValueOnce(false);
  mocks.signCoinSpends.mockResolvedValue({
    spend_bundle: { aggregated_signature: 'approved' },
  });
  mocks.submitTransaction.mockResolvedValue({});
  const button = mount();
  fill();
  fireEvent.click(button);
  const submit = await screen.findByText('Submit');
  await act(async () => {
    fireEvent.click(submit);
  });
  expect(mocks.signCoinSpends).not.toHaveBeenCalled();
  expect(mocks.submitTransaction).not.toHaveBeenCalled();
  fireEvent.click(submit);
  await waitFor(() => expect(mocks.submitTransaction).toHaveBeenCalledTimes(1));
  expect(mocks.promptIfEnabled).toHaveBeenCalledTimes(2);
  expect(mocks.submitTransaction).toHaveBeenCalledWith({
    spend_bundle: { coin_spends: [], aggregated_signature: 'approved' },
  });
});

it('ignores biometric approval after the user cancels', async () => {
  const approval = deferred();
  mocks.promptIfEnabled.mockReturnValueOnce(approval.promise);
  const button = mount();
  fill();
  fireEvent.click(button);
  fireEvent.click(await screen.findByText('Submit'));
  expect(mocks.promptIfEnabled).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByText('Cancel'));
  await act(async () => approval.resolve(true));
  expect(mocks.signCoinSpends).not.toHaveBeenCalled();
  expect(mocks.submitTransaction).not.toHaveBeenCalled();
});

it('blocks dismissal and repeat taps once submission has been dispatched', async () => {
  const broadcast = deferred();
  mocks.signCoinSpends.mockResolvedValue({
    spend_bundle: { aggregated_signature: 'approved' },
  });
  mocks.submitTransaction.mockReturnValueOnce(broadcast.promise);
  const button = mount();
  fill();
  fireEvent.click(button);
  const submit = await screen.findByText('Submit');
  fireEvent.click(submit);
  await waitFor(() => expect(mocks.submitTransaction).toHaveBeenCalledTimes(1));
  fireEvent.click(submit);
  expect(
    screen.getByRole('button', { name: 'Cancel' }).matches(':disabled'),
  ).toBe(true);
  expect(
    screen.getByRole('button', { name: 'Close' }).matches(':disabled'),
  ).toBe(true);
  fireEvent.keyDown(document, { key: 'Escape' });
  screen.getByRole('dialog');
  expect(button.matches(':disabled')).toBe(true);
  expect(mocks.submitTransaction).toHaveBeenCalledTimes(1);
  await act(async () => broadcast.resolve({}));
  expect(screen.queryByRole('dialog')).toBeNull();
});

it('reports a rejected submission and allows another preparation', async () => {
  const error = { kind: 'wallet', reason: 'Submission rejected' };
  mocks.signCoinSpends.mockResolvedValue({
    spend_bundle: { aggregated_signature: 'approved' },
  });
  mocks.submitTransaction.mockRejectedValueOnce(error);
  const button = mount();
  fill();
  fireEvent.click(button);
  fireEvent.click(await screen.findByText('Submit'));
  await waitFor(() => expect(mocks.addError).toHaveBeenCalledWith(error));
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(screen.queryByText('Assets')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Issue Token' }));
  await screen.findByText('Token Details');
  expect(mocks.issueCat).toHaveBeenCalledTimes(2);
});

it('lets an opted-in cold wallet export without signing or submitting', async () => {
  mocks.isReadOnly = true;
  mocks.allowUnsigned = true;
  const button = mount();
  fill();
  fireEvent.click(button);
  await screen.findByText('Copy JSON');
  for (const name of ['Sign Transaction', 'Submit']) {
    const action = screen.getByRole('button', { name });
    expect(action.matches(':disabled')).toBe(true);
    fireEvent.click(action);
  }
  expect(mocks.signCoinSpends).not.toHaveBeenCalled();
  expect(mocks.submitTransaction).not.toHaveBeenCalled();
});
