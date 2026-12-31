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
import { ComponentProps } from 'react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest';

const CAT = 'a'.repeat(64);

const host = vi.hoisted(() => ({
  getToken: vi.fn(),
  sync: null as ((event: { payload: { type: string } }) => void) | null,
  scan: null as ((text: string) => void) | null,
}));

vi.mock('../bindings', () => ({
  commands: { getToken: host.getToken },
  events: {
    syncEvent: {
      listen: async (handler: typeof host.sync) => {
        host.sync = handler;
        return vi.fn();
      },
    },
  },
}));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { precision: 12 } } }),
}));
vi.mock('@/hooks/useErrors', () => {
  const addError = vi.fn();
  return { useErrors: () => ({ addError }) };
});
vi.mock('@/hooks/useDefaultClawback', () => ({
  useDefaultClawback: () => ({ clawback: null }),
}));
vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: (onScan: (text: string) => void) => {
    host.scan = onScan;
    return { handleScanOrPaste: vi.fn(), handleScanImage: vi.fn() };
  },
}));
vi.mock('@/lib/handles', () => ({
  validateRecipient: async () => true,
  withHandleConfirmation: vi.fn(),
}));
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
vi.mock('@/components/confirmations/TokenConfirmation', () => ({
  TokenConfirmation: () => null,
}));
vi.mock('@/components/ConfirmationDialog', () => ({ default: () => null }));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/PasteInput', () => ({
  PasteInput: ({ value, onChange }: ComponentProps<'input'>) => (
    <input aria-label='address' value={value ?? ''} onChange={onChange} />
  ),
}));
vi.mock('@/components/ui/switch', () => ({ Switch: () => null }));
vi.mock('@/components/ui/masked-input', () => ({
  TokenAmountInput: ({ value, onChange }: ComponentProps<'input'>) => (
    <input aria-label='amount' value={value ?? ''} onChange={onChange} />
  ),
  FeeAmountInput: ({ value, onChange }: ComponentProps<'input'>) => (
    <input aria-label='fee' value={value ?? ''} onChange={onChange} />
  ),
}));

import Send from './Send';

function token(assetId: string | null) {
  return {
    asset_id: assetId,
    ticker: assetId ? 'TST' : 'XCH',
    precision: assetId ? 3 : 12,
    selectable_balance: '5000000000000',
  };
}

async function open(asset: string, query: string, fromLink = true) {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter
        initialEntries={[
          {
            pathname: `/wallet/send/${asset}`,
            search: query,
            state: fromLink ? { fromDeepLink: true } : null,
          },
        ]}
      >
        <Routes>
          <Route path='/wallet/send/:asset_id' element={<Send />} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
  await act(() => Promise.resolve());
}

const value = (label: string) =>
  screen.getByLabelText<HTMLInputElement>(label).value;

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

beforeEach(() => {
  host.getToken.mockImplementation(
    async ({ asset_id }: { asset_id: string | null }) => ({
      token: token(asset_id),
    }),
  );
});

afterEach(cleanup);

describe('Send opened from a link', () => {
  it('fills in an XCH send', async () => {
    await open(
      'xch',
      '?address=xch1abc&amount=1500000000000&fee=1000000&memos=Lunch',
    );
    expect(value('address')).toBe('xch1abc');
    expect(value('amount')).toBe('1.5');
    expect(value('fee')).toBe('0.000001');
    screen.getByDisplayValue('Lunch');
    screen.getByText('Opened from a link');
  });

  it("uses the CAT's precision for the amount and XCH's for the fee", async () => {
    await open(CAT, '?address=xch1abc&amount=1500&fee=1000000');
    expect(value('amount')).toBe('1.5');
    expect(value('fee')).toBe('0.000001');
  });

  it("keeps the user's edits when the token refreshes", async () => {
    await open('xch', '?address=xch1abc&amount=1500000000000');
    fireEvent.change(screen.getByLabelText('amount'), {
      target: { value: '2' },
    });
    const calls = host.getToken.mock.calls.length;
    await act(async () => host.sync?.({ payload: { type: 'coin_state' } }));

    expect(host.getToken.mock.calls.length).toBe(calls + 1);
    expect(value('amount')).toBe('2');
  });

  it('keeps an address scanned before the token loads', async () => {
    let load: (response: unknown) => void = vi.fn();
    host.getToken.mockReturnValue(new Promise((resolve) => (load = resolve)));
    await open('xch', '?address=xch1abc&amount=1500000000000');
    act(() => host.scan?.('xch1scanned'));
    await act(async () => load({ token: token(null) }));

    expect(value('address')).toBe('xch1scanned');
    expect(value('amount')).toBe('1.5');
  });

  it('shows no notice when opened inside Sage', async () => {
    await open('xch', '', false);
    expect(screen.queryByText('Opened from a link')).toBeNull();
  });
});
