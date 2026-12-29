// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { ReactNode } from 'react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Send from './Send';

const ADDRESS = 'txch1address';
const CAT = 'ca'.repeat(32);

const host = vi.hoisted(() => ({
  sendXch: vi.fn(),
  sendCat: vi.fn(),
  bulkSendXch: vi.fn(),
  bulkSendCat: vi.fn(),
  getToken: vi.fn(),
  addError: vi.fn(),
}));

vi.mock('@/bindings', () => ({
  commands: host,
  events: { syncEvent: { listen: async () => () => undefined } },
}));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/state', () => ({
  useWalletState: () => ({
    sync: { unit: { ticker: 'TXCH', precision: 12 } },
  }),
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: host.addError }),
}));
vi.mock('@/hooks/useDefaultFee', () => ({
  useDefaultFee: () => ({ fee: '0' }),
}));
vi.mock('@/hooks/useDefaultClawback', () => ({
  useDefaultClawback: () => ({ clawback: { days: 1, hours: 0, minutes: 0 } }),
}));
vi.mock('@/hooks/usePrices', () => ({
  usePrices: () => ({
    fiatCurrency: 'USD',
    getPriceInFiat: (assetId: string | null) => (assetId === null ? 2 : 0),
    getBalanceInFiat: (_: unknown, amount: string) =>
      String(Number(amount) * 2),
  }),
}));
vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: () => ({}),
}));
vi.mock('@/lib/handles', () => ({
  validateRecipient: async (value: string) => value.startsWith('txch1'),
  withHandleConfirmation: (send: (confirmed: never[]) => unknown) => send([]),
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/ConfirmationDialog', () => ({
  default: ({
    response,
    close,
    onConfirm,
    additionalData,
  }: {
    response: unknown;
    close: () => void;
    onConfirm: () => void;
    additionalData?: { title: string; content: ReactNode };
  }) =>
    response ? (
      <section aria-label='Confirmation'>
        {JSON.stringify(response)}
        {additionalData?.title}
        {additionalData?.content}
        <button type='button' onClick={close}>
          Close it
        </button>
        <button type='button' onClick={onConfirm}>
          Confirm it
        </button>
      </section>
    ) : null,
}));
vi.mock('@/components/HandleResolution', () => ({
  HandleResolution: () => null,
  HandleResolutionList: () => null,
}));
vi.mock('@/components/WalletAddressPicker', () => ({
  WalletAddressPicker: ({
    onSelect,
  }: {
    onSelect: (address: string) => void;
  }) => (
    <button type='button' onClick={() => onSelect('txch1another')}>
      Pick another wallet
    </button>
  ),
}));
vi.mock('@/components/contacts/ContactPicker', () => ({
  ContactPicker: () => null,
  RecipientContact: () => null,
}));
vi.mock('@/components/selectors/TokenSelector', () => ({
  TokenSelector: ({ onChange }: { onChange: (id: string | null) => void }) => (
    <button type='button' onClick={() => onChange('ca'.repeat(32))}>
      Pick the CAT
    </button>
  ),
}));

i18n.loadAndActivate({ locale: 'en-US', messages: {} });

beforeEach(() => {
  host.getToken.mockImplementation(
    async ({ asset_id }: { asset_id: string | null }) => ({
      token: asset_id
        ? { asset_id, ticker: 'DUSD', precision: 3, selectable_balance: 9000 }
        : {
            asset_id,
            ticker: 'TXCH',
            precision: 12,
            selectable_balance: '5000000000000',
          },
    }),
  );
  for (const send of [
    host.sendXch,
    host.sendCat,
    host.bulkSendXch,
    host.bulkSendCat,
  ]) {
    send.mockResolvedValue({});
  }
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.resetAllMocks();
});

async function open(path = '/wallet/send/xch') {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={['/wallet', path]}>
        <Routes>
          <Route path='/wallet' element={<p>Previous page</p>} />
          <Route path='/wallet/send/:asset_id' element={<Send />} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
  await waitFor(() => expect(review().hasAttribute('disabled')).toBe(false));
}

const review = () => screen.getByRole('button', { name: 'Review' });
const showMore = () =>
  fireEvent.click(screen.getByRole('button', { name: /^More options/ }));
const type = (label: string, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } });

it('sends XCH to the recipient from the address book', async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1.5');
  expect(screen.getByText(/^About/).textContent).toBe('About $3.00');
  type('Network Fee', '0.0001');
  fireEvent.click(review());

  await waitFor(() => expect(host.sendXch).toHaveBeenCalledOnce());
  expect(host.sendXch).toHaveBeenCalledWith({
    address: ADDRESS,
    amount: '1500000000000',
    deduct_fee: false,
    fee: '100000000',
    fee_per_cost: null,
    memos: [],
    clawback: null,
    confirmed_handles: [],
  });
});

it('has the transaction and its memo confirmed', async () => {
  host.sendXch.mockResolvedValue({ summary: 'built' });
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  showMore();
  type('Memo (optional)', 'for lunch');
  expect(screen.queryByRole('region', { name: 'Confirmation' })).toBeNull();
  fireEvent.click(review());

  const confirmation = await screen.findByRole('region', {
    name: 'Confirmation',
  });
  expect(confirmation.textContent).toContain('{"summary":"built"}Send TXCH');
  expect(confirmation.textContent).toContain('for lunch');

  fireEvent.click(screen.getByRole('button', { name: 'Close it' }));
  expect(screen.queryByRole('region', { name: 'Confirmation' })).toBeNull();

  fireEvent.click(review());
  fireEvent.click(await screen.findByRole('button', { name: 'Confirm it' }));
  expect(await screen.findByText('Previous page')).toBeTruthy();
});

it("can't send more than there is", async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '5.1');
  type('Network Fee', '0');
  fireEvent.click(review());

  expect(
    await screen.findByText('Amount exceeds spendable balance'),
  ).toBeTruthy();
  expect(host.sendXch).not.toHaveBeenCalled();
});

it("says so when the wallet doesn't have the token", async () => {
  host.getToken.mockResolvedValue({ token: null });
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={[`/wallet/send/${CAT}`]}>
        <Routes>
          <Route path='/wallet/send/:asset_id' element={<Send />} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
  expect(
    await screen.findByText(/^This wallet doesn.t have that token/),
  ).toBeTruthy();
  expect(review().hasAttribute('disabled')).toBe(true);
});

it('drops the pending review when a wallet picker replaces the recipient', async () => {
  let finish!: (value: unknown) => void;
  host.sendXch.mockReturnValueOnce(
    new Promise((resolve) => {
      finish = resolve;
    }),
  );
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  fireEvent.click(review());
  await waitFor(() => expect(host.sendXch).toHaveBeenCalledOnce());
  fireEvent.click(screen.getByRole('button', { name: 'Pick another wallet' }));
  await act(async () => finish({ summary: 'old address' }));
  expect(screen.queryByRole('region', { name: 'Confirmation' })).toBeNull();
  fireEvent.click(review());
  await screen.findByRole('region', { name: 'Confirmation' });
  expect(host.sendXch).toHaveBeenLastCalledWith(
    expect.objectContaining({ address: 'txch1another' }),
  );
});

it('ignores a late XCH response while reviewing a CAT and its memo', async () => {
  let finish!: (value: unknown) => void;
  host.sendXch.mockReturnValueOnce(
    new Promise((resolve) => {
      finish = resolve;
    }),
  );
  host.sendCat.mockResolvedValueOnce({ summary: 'second' });
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  showMore();
  type('Memo (optional)', 'first memo');
  fireEvent.click(review());
  await waitFor(() => expect(host.sendXch).toHaveBeenCalledOnce());

  fireEvent.click(screen.getByRole('button', { name: 'Pick the CAT' }));
  await screen.findByText(/DUSD available/);
  type('Amount', '2');
  type('Memo (optional)', 'second memo');
  fireEvent.click(review());
  const confirmation = await screen.findByRole('region', {
    name: 'Confirmation',
  });
  expect(confirmation.textContent).toContain('{"summary":"second"}Send DUSD');
  expect(confirmation.textContent).toContain('second memo');
  const reviewed = confirmation.textContent;

  await act(async () => finish({ summary: 'first' }));
  expect(screen.getByRole('region', { name: 'Confirmation' }).textContent).toBe(
    reviewed,
  );
});

it("sends another token's own amount after switching to it", async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1.5');
  type('Network Fee', '0');
  fireEvent.click(screen.getByRole('button', { name: 'Pick the CAT' }));

  await screen.findByText(/DUSD available/);
  expect((screen.getByLabelText('Amount') as HTMLInputElement).value).toBe('');
  type('Amount', '2');
  fireEvent.click(review());

  await waitFor(() => expect(host.sendCat).toHaveBeenCalledOnce());
  expect(host.sendCat).toHaveBeenCalledWith(
    expect.objectContaining({ asset_id: CAT, amount: '2000' }),
  );
  expect(host.sendXch).not.toHaveBeenCalled();
});

it("can't send before the token has loaded", async () => {
  await open();
  host.getToken.mockReturnValue(new Promise(() => undefined));
  fireEvent.click(screen.getByRole('button', { name: 'Pick the CAT' }));
  await waitFor(() => expect(review().hasAttribute('disabled')).toBe(true));
});

it('sends to several people with a memo', async () => {
  await open();
  showMore();
  type('Memo (optional)', 'hi');
  fireEvent.click(screen.getByLabelText('Send in Bulk (Airdrop)'));
  type('To', `${ADDRESS}\n${ADDRESS}2\n${ADDRESS}`);
  type('Amount for Each Person', '1');
  type('Network Fee', '0');
  fireEvent.click(review());

  await waitFor(() => expect(host.bulkSendXch).toHaveBeenCalledOnce());
  expect(host.bulkSendXch).toHaveBeenCalledWith({
    addresses: [ADDRESS, `${ADDRESS}2`],
    amount: '1000000000000',
    fee: '0',
    fee_per_cost: null,
    memos: ['6869'],
    confirmed_handles: [],
  });
});

it('says which options are used while they are out of sight', async () => {
  await open();
  showMore();
  type('Memo (optional)', 'hi');
  fireEvent.click(screen.getByLabelText('Clawback'));
  showMore();
  expect(
    screen.getByRole('button', {
      name: 'More options, using: memo, clawback',
    }),
  ).toBeTruthy();
});

it('opens the options to show a mistake in them', async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  showMore();
  fireEvent.click(screen.getByLabelText('Hex memo'));
  type('Memo (optional)', 'xyz');
  showMore();
  fireEvent.click(review());

  expect(await screen.findByText(/Memo must be valid hex/)).toBeTruthy();
  expect(host.sendXch).not.toHaveBeenCalled();
});

it.each([
  ['xch', host.sendXch, { amount: '1000000000000', deduct_fee: false }],
  [CAT, host.sendCat, { asset_id: CAT, amount: '1000' }],
])('sends %s with a take-back window', async (asset, command, params) => {
  vi.useFakeTimers({ now: 1_800_000_000_000, toFake: ['Date'] });
  await open(`/wallet/send/${asset}?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  showMore();
  fireEvent.click(screen.getByLabelText('Clawback'));
  fireEvent.click(review());

  await waitFor(() => expect(command).toHaveBeenCalledOnce());
  expect(command).toHaveBeenCalledWith({
    ...params,
    address: ADDRESS,
    fee: '0',
    fee_per_cost: null,
    memos: [],
    // The default of one day.
    clawback: 1_800_000_000 + 24 * 60 * 60,
    confirmed_handles: [],
  });
});

it('takes the fee out of the whole balance', async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Network Fee', '0.1');
  fireEvent.click(
    screen.getByRole('button', { name: 'Use maximum spendable balance' }),
  );
  fireEvent.click(review());

  await waitFor(() => expect(host.sendXch).toHaveBeenCalledOnce());
  expect(host.sendXch).toHaveBeenCalledWith(
    expect.objectContaining({
      amount: '5000000000000',
      deduct_fee: true,
      fee: '100000000000',
    }),
  );
});

it('sends a token to several people', async () => {
  await open(`/wallet/send/${CAT}`);
  showMore();
  fireEvent.click(screen.getByLabelText('Send in Bulk (Airdrop)'));
  type('To', `${ADDRESS}, ${ADDRESS}2`);
  type('Amount for Each Person', '2.5');
  type('Network Fee', '0');
  fireEvent.click(review());

  await waitFor(() => expect(host.bulkSendCat).toHaveBeenCalledOnce());
  expect(host.bulkSendCat).toHaveBeenCalledWith({
    asset_id: CAT,
    addresses: [ADDRESS, `${ADDRESS}2`],
    amount: '2500',
    fee: '0',
    fee_per_cost: null,
    memos: [],
    confirmed_handles: [],
  });
});

it("isn't blocked by a take-back window that several people can't have", async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  showMore();
  fireEvent.click(screen.getByLabelText('Clawback'));
  // Not a valid window: it has already ended.
  fireEvent.change(screen.getByLabelText(/^Days/), { target: { value: '0' } });
  fireEvent.click(screen.getByLabelText('Send in Bulk (Airdrop)'));
  fireEvent.click(review());

  await waitFor(() => expect(host.bulkSendXch).toHaveBeenCalledOnce());
});

it('keeps the take-back window after trying a send to several people', async () => {
  vi.useFakeTimers({ now: 1_800_000_000_000, toFake: ['Date'] });
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  showMore();
  fireEvent.click(screen.getByLabelText('Clawback'));
  fireEvent.change(screen.getByLabelText(/^Days/), { target: { value: '3' } });
  const bulk = screen.getByLabelText('Send in Bulk (Airdrop)');
  fireEvent.click(bulk);
  expect(screen.queryByLabelText(/^Days/)).toBeNull();
  showMore();
  expect(
    screen.getByRole('button', { name: 'More options, using: bulk send' }),
  ).toBeTruthy();
  showMore();
  fireEvent.click(screen.getByLabelText('Send in Bulk (Airdrop)'));
  fireEvent.click(review());

  await waitFor(() => expect(host.sendXch).toHaveBeenCalledOnce());
  expect(host.sendXch).toHaveBeenCalledWith(
    expect.objectContaining({ clawback: 1_800_000_000 + 3 * 24 * 60 * 60 }),
  );
});

it('opens the options to show a take-back window that has already ended', async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network Fee', '0');
  showMore();
  fireEvent.click(screen.getByLabelText('Clawback'));
  fireEvent.change(screen.getByLabelText(/^Days/), { target: { value: '0' } });
  showMore();
  expect(screen.queryByLabelText(/^Days/)).toBeNull();
  fireEvent.click(review());

  expect(await screen.findByLabelText(/^Days/)).toBeTruthy();
  expect(host.sendXch).not.toHaveBeenCalled();
});
