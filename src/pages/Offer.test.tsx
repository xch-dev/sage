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
import { ReactNode } from 'react';
import { InitialEntry, MemoryRouter, Route, Routes } from 'react-router-dom';
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest';

const host = vi.hoisted(() => ({
  viewOffer: vi.fn(async (_args: unknown): Promise<unknown> => undefined),
  takeOffer: vi.fn(async (_args: unknown): Promise<unknown> => undefined),
  addError: vi.fn(),
  promptIfEnabled: vi.fn(async () => true),
}));

vi.mock('@/bindings', () => ({
  commands: {
    viewOffer: (args: unknown) => host.viewOffer(args),
    takeOffer: (args: unknown) => host.takeOffer(args),
  },
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: host.addError }),
}));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: host.promptIfEnabled }),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ isReadOnly: false }),
}));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { precision: 12 } } }),
}));
vi.mock('@/hooks/useNetwork', () => ({
  useNetwork: () => ({ isTestnet: true }),
}));
vi.mock('@/lib/offerData', () => ({
  resolveOfferData: async (offer: string) => offer,
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/Container', () => ({
  default: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));
vi.mock('@/components/ConfirmationDialog', () => ({ default: () => null }));
vi.mock('@/components/ReadOnlyButton', () => ({
  ReadOnlyButton: ({
    children,
    onClick,
    disabled,
  }: {
    children: ReactNode;
    onClick: () => void;
    disabled?: boolean;
  }) => (
    <button type='button' onClick={onClick} disabled={disabled}>
      {children}
    </button>
  ),
}));
// The offer's contents aren't what these tests are about, only its status.
vi.mock('@/components/OfferCard', () => ({
  OfferCard: ({ status, content }: { status?: string; content: ReactNode }) => (
    <div>
      <span data-testid='status'>{status}</span>
      {content}
    </div>
  ),
}));
vi.mock('@/components/ui/masked-input', () => ({
  FeeAmountInput: (props: {
    id?: string;
    value?: string;
    onKeyDown?: (event: React.KeyboardEvent<HTMLInputElement>) => void;
  }) => (
    <input
      aria-label='Network fee'
      id={props.id}
      value={props.value}
      readOnly
      onKeyDown={props.onKeyDown}
    />
  ),
  TokenAmountInput: () => null,
}));

import { Offer } from './Offer';

const start = 1_800_000_000_000;

function viewedOffer(status: string, expirationTimestamp: number | null) {
  return {
    status,
    handle_nfts: [],
    offer: {
      fee: '0',
      maker: [],
      taker: [],
      expiration_height: null,
      expiration_timestamp: expirationTimestamp,
      partial: null,
    },
  };
}

async function renderOffer(entry: InitialEntry = '/offers/view/offer1test') {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={[entry]}>
        <Routes>
          <Route path='/offers/view/:offer' element={<Offer />} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );

  // Lets the offer load.
  await act(async () => {
    await vi.advanceTimersByTimeAsync(0);
  });
}

function takeButton() {
  return screen.getByRole('button', { name: 'Take Offer' });
}

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(start);
  host.takeOffer.mockResolvedValue({
    summary: {},
    spend_bundle: {},
    transaction_id: '00',
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.clearAllMocks();
});

describe('Offer', () => {
  it('takes an offer that has not expired', async () => {
    host.viewOffer.mockResolvedValue(viewedOffer('active', start / 1000 + 60));
    await renderOffer();

    expect(takeButton().hasAttribute('disabled')).toBe(false);
    expect(screen.queryByText('This offer has expired')).toBeNull();

    await act(async () => {
      fireEvent.click(takeButton());
    });
    expect(host.takeOffer).toHaveBeenCalledTimes(1);
  });

  it("fills in a link's fee and says the page came from a link", async () => {
    host.viewOffer.mockResolvedValue(viewedOffer('active', null));
    await renderOffer({
      pathname: '/offers/view/offer1test',
      search: '?fee=2000000',
      state: { fromDeepLink: true },
    });

    expect(screen.getByLabelText<HTMLInputElement>('Network fee').value).toBe(
      '0.000002',
    );
    screen.getByText('Opened from a link');
  });

  it("doesn't say an offer opened in Sage came from a link", async () => {
    host.viewOffer.mockResolvedValue(viewedOffer('active', null));
    await renderOffer();
    expect(screen.queryByText('Opened from a link')).toBeNull();
  });

  it("doesn't take an offer when the biometric prompt is refused", async () => {
    host.viewOffer.mockResolvedValue(viewedOffer('active', null));
    host.promptIfEnabled.mockResolvedValueOnce(false);
    await renderOffer();

    await act(async () => {
      fireEvent.click(takeButton());
    });
    expect(host.promptIfEnabled).toHaveBeenCalledTimes(1);
    expect(host.takeOffer).not.toHaveBeenCalled();
  });

  it("can't take an offer that was expired when it was loaded", async () => {
    // Expired by height, so only the status says so.
    host.viewOffer.mockResolvedValue(viewedOffer('expired', null));
    await renderOffer();

    expect(takeButton().hasAttribute('disabled')).toBe(true);
    screen.getByText('This offer has expired');

    await act(async () => {
      fireEvent.keyDown(screen.getByLabelText('Network fee'), {
        key: 'Enter',
      });
    });
    expect(host.takeOffer).not.toHaveBeenCalled();
    expect(host.addError).toHaveBeenCalledTimes(1);
  });

  it("can't take an offer that expires while it's open", async () => {
    host.viewOffer.mockResolvedValue(viewedOffer('active', start / 1000 + 60));
    await renderOffer();

    expect(takeButton().hasAttribute('disabled')).toBe(false);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });

    expect(takeButton().hasAttribute('disabled')).toBe(true);
    expect(screen.getByTestId('status').textContent).toBe('expired');
    screen.getByText('This offer has expired');
  });

  it("doesn't take an expired offer with Enter before the page updates", async () => {
    host.viewOffer.mockResolvedValue(viewedOffer('active', start / 1000 + 60));
    await renderOffer();

    // The clock passes the deadline without the page's timer having fired.
    vi.setSystemTime(start + 60_000);

    await act(async () => {
      fireEvent.keyDown(screen.getByLabelText('Network fee'), {
        key: 'Enter',
      });
    });
    expect(host.takeOffer).not.toHaveBeenCalled();
    expect(host.addError).toHaveBeenCalledWith(
      expect.objectContaining({
        reason: 'This offer has expired, so it can no longer be taken.',
      }),
    );
  });
});
