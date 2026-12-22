// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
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
  usePrices: () => ({ fiatCurrency: null, getPriceInFiat: () => 0 }),
}));
vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: () => ({}),
}));
vi.mock('@/lib/handles', () => ({
  validateRecipient: async (value: string) => value.startsWith('txch1'),
  withHandleConfirmation: (send: (confirmed: never[]) => unknown) => send([]),
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/ConfirmationDialog', () => ({ default: () => null }));
vi.mock('@/components/HandleResolution', () => ({
  HandleResolution: () => null,
  HandleResolutionList: () => null,
}));
vi.mock('@/components/WalletAddressPicker', () => ({
  WalletAddressPicker: () => null,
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
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe = vi.fn();
      unobserve = vi.fn();
      disconnect = vi.fn();
    },
  );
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
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

async function open(path = '/wallet/send/xch') {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={[path]}>
        <Routes>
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
  type('Network fee', '0.0001');
  fireEvent.click(review());

  await waitFor(() => expect(host.sendXch).toHaveBeenCalledOnce());
  expect(host.sendXch).toHaveBeenCalledWith({
    address: ADDRESS,
    amount: '1500000000000',
    deduct_fee: false,
    fee: '100000000',
    memos: [],
    clawback: null,
    confirmed_handles: [],
  });
});

it("sends another token's own amount after switching to it", async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1.5');
  type('Network fee', '0');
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
  fireEvent.click(screen.getByLabelText('Send to several people (airdrop)'));
  type('To', `${ADDRESS}\n${ADDRESS}2`);
  type('Amount for each person', '1');
  type('Network fee', '0');
  fireEvent.click(review());

  await waitFor(() => expect(host.bulkSendXch).toHaveBeenCalledOnce());
  expect(host.bulkSendXch).toHaveBeenCalledWith({
    addresses: [ADDRESS, `${ADDRESS}2`],
    amount: '1000000000000',
    fee: '0',
    memos: ['6869'],
    confirmed_handles: [],
  });
});

it('says which options are used while they are out of sight', async () => {
  await open();
  showMore();
  type('Memo (optional)', 'hi');
  fireEvent.click(screen.getByLabelText('Take-back window (clawback)'));
  showMore();
  expect(
    screen.getByRole('button', {
      name: 'More options, using: memo, take-back window',
    }),
  ).toBeTruthy();
});

it('opens the options to show a mistake in them', async () => {
  await open(`/wallet/send/xch?to=${ADDRESS}`);
  type('Amount', '1');
  type('Network fee', '0');
  showMore();
  fireEvent.click(screen.getByLabelText('Hex memo'));
  type('Memo (optional)', 'xyz');
  showMore();
  fireEvent.click(review());

  expect(await screen.findByText(/Memo must be valid hex/)).toBeTruthy();
  expect(host.sendXch).not.toHaveBeenCalled();
});
