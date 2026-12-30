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
import { ReactNode, useEffect, useRef } from 'react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

interface DialogProps {
  fee: string;
  splitNftOffers: boolean;
  preSplitFee: string | null;
  onConfirm: (preSplitFee: string | null) => void;
}

interface SelectorProps {
  prefix: string;
  assets: Assets;
  setAssets: (assets: Assets) => void;
  priceControl?: SwapPriceControl | null;
}

const dialog = vi.hoisted(() => ({ props: null as DialogProps | null }));
const selectors = vi.hoisted(
  () => ({}) as Record<string, SelectorProps | undefined>,
);
const addError = vi.hoisted(() => vi.fn());
// Whether each fee input, by its label, allows an automatic fee.
const feeInputs = vi.hoisted(() => new Map<string, boolean>());
const progress = vi.hoisted(() => ({
  clearOfferState: null as ((offers: string[]) => void) | null,
  preSplitFee: undefined as string | null | undefined,
}));

vi.mock('@/bindings', () => ({
  commands: { getToken: vi.fn(() => Promise.resolve({ token: null })) },
  events: { syncEvent: { listen: vi.fn(() => Promise.resolve(vi.fn())) } },
}));
vi.mock('@/components/selectors/AssetSelector', () => ({
  AssetSelector: (props: SelectorProps) => {
    selectors[props.prefix] = props;
    return null;
  },
}));
vi.mock('@/components/Container', () => ({
  default: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));
vi.mock('@/components/ExpirationInput', () => ({
  ExpirationInput: () => null,
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/ReadOnlyButton', () => ({
  ReadOnlyButton: ({
    children,
    onClick,
  }: {
    children: ReactNode;
    onClick: () => void;
  }) => (
    <button type='button' onClick={onClick}>
      {children}
    </button>
  ),
}));
vi.mock('@/components/ui/masked-input', () => ({
  // Named like the real input, which defaults to "Network fee amount".
  FeeAmountInput: (props: {
    'aria-label'?: string;
    allowAuto?: boolean;
    value?: string;
    onValueChange?: (
      values: { value: string },
      sourceInfo: { source: 'prop' | 'event' },
    ) => void;
  }) => <MockFeeInput {...props} />,
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError }),
}));
vi.mock('@/hooks/useDefaultOfferExpiry', () => ({
  useDefaultOfferExpiry: () => ({ expiry: { enabled: false } }),
}));
vi.mock('@/components/dialogs/MakeOfferConfirmationDialog', () => ({
  MakeOfferConfirmationDialog: (props: DialogProps) => {
    dialog.props = props;
    return null;
  },
}));
vi.mock('@/components/dialogs/OfferCreationProgressDialog', () => ({
  OfferCreationProgressDialog: (props: {
    clearOfferState: (offers: string[]) => void;
    preSplitFee: string | null;
  }) => {
    progress.clearOfferState = props.clearOfferState;
    progress.preSplitFee = props.preSplitFee;
    return null;
  },
}));

import type { SwapPriceControl } from '@/hooks/useOfferPriceControl';
import { Assets, OfferState, useOfferState } from '@/state';
import { MakeOffer } from './MakeOffer';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

// Like react-number-format, reports a change when the value prop changes.
function MockFeeInput(props: {
  'aria-label'?: string;
  allowAuto?: boolean;
  value?: string;
  onValueChange?: (
    values: { value: string },
    sourceInfo: { source: 'prop' | 'event' },
  ) => void;
}) {
  const { value = '', onValueChange } = props;
  const previous = useRef(value);
  const label = props['aria-label'] ?? 'Network fee amount';
  feeInputs.set(label, props.allowAuto ?? true);

  useEffect(() => {
    if (previous.current === value) return;
    previous.current = value;
    onValueChange?.({ value }, { source: 'prop' });
  }, [value, onValueChange]);

  return (
    <input
      aria-label={label}
      value={value}
      onChange={(e) =>
        onValueChange?.({ value: e.target.value }, { source: 'event' })
      }
    />
  );
}

afterEach(() => {
  cleanup();
  useOfferState.setState(null);
  dialog.props = null;
  delete selectors.offer;
  delete selectors.requested;
  addError.mockClear();
  feeInputs.clear();
  localStorage.clear();
});

function renderWithOfferedNfts(count: number | string[]) {
  const nfts =
    typeof count === 'number'
      ? Array.from({ length: count }, (_, i) => `nft${i}`)
      : count;

  useOfferState.setState({
    fee: '',
    expiration: null,
    offered: {
      tokens: [],
      nfts,
      options: [],
    },
    requested: { tokens: [], nfts: [], options: [] },
    splitNftOffers: false,
    preSplit: false,
    preSplitFee: '',
  });

  renderPage();
}

function renderPage() {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <MakeOffer />
      </MemoryRouter>
    </I18nProvider>,
  );
}

function radio(name: string) {
  return screen.getByRole('radio', { name }) as HTMLInputElement;
}

function toggle(name: string) {
  return screen.getByRole('switch', { name }) as HTMLButtonElement;
}

describe('MakeOffer settings', () => {
  it('only asks about separate NFT offers when offering several NFTs', () => {
    renderWithOfferedNfts(1);
    expect(screen.queryByRole('group', { name: 'NFT offers' })).toBeNull();

    cleanup();
    renderWithOfferedNfts(2);
    expect(screen.getByRole('group', { name: 'NFT offers' })).toBeTruthy();
    expect(radio('One offer').checked).toBe(true);
  });

  it('passes the coin splitting and NFT offer choices to the dialog', () => {
    renderWithOfferedNfts(2);
    expect(dialog.props?.preSplitFee).toBeNull();
    expect(dialog.props?.splitNftOffers).toBe(false);

    expect(screen.queryByLabelText('Split fee')).toBeNull();
    fireEvent.click(toggle('Split coins first'));
    expect(dialog.props?.preSplitFee).toBe('');
    expect(screen.getByLabelText('Split fee')).toBeTruthy();

    fireEvent.click(radio('One offer per NFT'));
    expect(dialog.props?.splitNftOffers).toBe(true);
    expect(dialog.props?.preSplitFee).toBeNull();
    expect(toggle('Split coins first').disabled).toBe(true);
    expect(toggle('Split coins first').getAttribute('aria-checked')).toBe(
      'false',
    );

    fireEvent.click(radio('One offer'));
    expect(dialog.props?.splitNftOffers).toBe(false);
    expect(dialog.props?.preSplitFee).toBe('');
  });

  it("only lets the split fee be automatic, since an offer's cost isn't known", () => {
    renderWithOfferedNfts(1);
    fireEvent.click(toggle('Split coins first'));

    expect(feeInputs.get('Network fee amount')).toBe(false);
    expect(feeInputs.get('Split fee')).toBe(true);
  });

  it("doesn't count an NFT row that hasn't been filled in", () => {
    renderWithOfferedNfts(['nft0', '']);

    expect(screen.queryByRole('group', { name: 'NFT offers' })).toBeNull();
    expect(toggle('Split coins first').disabled).toBe(false);
  });

  it('passes each typed fee to the dialog', () => {
    renderWithOfferedNfts(2);
    fireEvent.change(screen.getByLabelText('Network fee amount'), {
      target: { value: '0.25' },
    });
    fireEvent.click(toggle('Split coins first'));
    fireEvent.change(screen.getByLabelText('Split fee'), {
      target: { value: '0.0001' },
    });

    expect(dialog.props?.fee).toBe('0.25');
    expect(dialog.props?.preSplitFee).toBe('0.0001');

    // The split fee comes back after splitting the NFT offers and undoing it.
    fireEvent.click(radio('One offer per NFT'));
    expect(dialog.props?.preSplitFee).toBeNull();
    fireEvent.click(radio('One offer'));
    expect(dialog.props?.preSplitFee).toBe('0.0001');
    expect(dialog.props?.fee).toBe('0.25');
  });

  it('keeps the split choices after leaving the page and coming back', () => {
    renderWithOfferedNfts(2);
    fireEvent.click(radio('One offer per NFT'));
    cleanup();

    renderPage();
    expect(radio('One offer per NFT').checked).toBe(true);
    expect(dialog.props?.splitNftOffers).toBe(true);

    fireEvent.click(radio('One offer'));
    fireEvent.click(toggle('Split coins first'));
    fireEvent.change(screen.getByLabelText('Split fee'), {
      target: { value: '0.0002' },
    });
    cleanup();

    renderPage();
    expect(toggle('Split coins first').getAttribute('aria-checked')).toBe(
      'true',
    );
    expect((screen.getByLabelText('Split fee') as HTMLInputElement).value).toBe(
      '0.0002',
    );
    expect(dialog.props?.preSplitFee).toBe('0.0002');
  });

  it('splits coins by default, paying the default fee', () => {
    localStorage.setItem('defaultFee', JSON.stringify({ fee: '0.001' }));
    renderPage();

    expect(toggle('Split coins first').getAttribute('aria-checked')).toBe(
      'true',
    );
    expect((screen.getByLabelText('Split fee') as HTMLInputElement).value).toBe(
      '0.001',
    );
    expect(dialog.props?.preSplitFee).toBe('0.001');
  });

  it('splits coins by default with an automatic fee', () => {
    renderPage();

    expect(toggle('Split coins first').getAttribute('aria-checked')).toBe(
      'true',
    );
    // The split is a complete transaction, so its fee can be calculated from its cost.
    expect(dialog.props?.preSplitFee).toBe('auto:standard');
  });

  it('makes the offer with the split fee as it was confirmed', () => {
    renderPage();

    // The confirmation fixes an automatic fee at the rate it showed.
    act(() => dialog.props?.onConfirm('auto:48.15'));
    expect(progress.preSplitFee).toBe('auto:48.15');
  });

  it("doesn't split coins when the setting is off", () => {
    localStorage.setItem('default-offer-split', 'false');
    renderPage();

    expect(toggle('Split coins first').getAttribute('aria-checked')).toBe(
      'false',
    );
    expect(dialog.props?.preSplitFee).toBeNull();
  });

  it('clears the offer on Cancel', () => {
    renderWithOfferedNfts(1);
    act(() => useOfferState.setState({ fee: '0.5' }));

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(useOfferState.getState()).toBeNull();
  });

  it('clears the offer on Cancel with a split fee set', () => {
    renderWithOfferedNfts(1);
    act(() =>
      useOfferState.setState({ preSplit: true, preSplitFee: '0.0002' }),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(useOfferState.getState()).toBeNull();
  });

  it('clears the offer on Done after creating it', () => {
    renderWithOfferedNfts(1);
    act(() =>
      useOfferState.setState({
        fee: '0.5',
        preSplit: true,
        preSplitFee: '0.0002',
      }),
    );

    act(() => progress.clearOfferState?.(['offer1']));
    expect(useOfferState.getState()).toBeNull();
  });

  it('shows the stored network fee when coming back', () => {
    renderWithOfferedNfts(1);
    fireEvent.change(screen.getByLabelText('Network fee amount'), {
      target: { value: '0.5' },
    });
    cleanup();

    renderPage();
    expect(
      (screen.getByLabelText('Network fee amount') as HTMLInputElement).value,
    ).toBe('0.5');
  });

  it('sets and clears the expiration', () => {
    renderWithOfferedNfts(0);
    expect(toggle('Expiration').getAttribute('aria-checked')).toBe('false');

    fireEvent.click(toggle('Expiration'));
    expect(useOfferState.getState()?.expiration).toEqual({
      days: '1',
      hours: '0',
      minutes: '0',
    });

    fireEvent.click(toggle('Expiration'));
    expect(useOfferState.getState()?.expiration).toBeNull();
  });
});

describe('MakeOffer price', () => {
  const USDC = 'a'.repeat(64);

  const tokens = (asset_id: string | null, amount: string): Assets => ({
    tokens: [{ asset_id, amount }],
    nfts: [],
    options: [],
  });

  function renderSwap(
    offered: string,
    requested: string,
    price: OfferState['price'] = null,
  ) {
    useOfferState.setState({
      fee: '',
      expiration: null,
      offered: tokens(USDC, offered),
      requested: tokens(null, requested),
      splitNftOffers: false,
      preSplit: false,
      preSplitFee: '',
      price,
    });
    renderPage();
  }

  const stored = () => useOfferState.getState();
  const requestedAmount = () => stored()?.requested.tokens[0]?.amount;
  const priceControl = () => selectors.requested?.priceControl;

  it('only offers a price control for the requested token', () => {
    renderSwap('28', '33.6');
    expect(priceControl()).toBeTruthy();
    expect(selectors.offer?.priceControl).toBeUndefined();
  });

  it('keeps the requested amount in step with the price', () => {
    renderSwap('', '');

    act(() => priceControl()?.setByPrice(true));
    expect(stored()?.price).toEqual({ value: '', quoteIsRequested: true });

    act(() => priceControl()?.setValue('1.2'));
    expect(requestedAmount()).toBe('');

    act(() => selectors.offer?.setAssets(tokens(USDC, '28')));
    expect(requestedAmount()).toBe('33.6');

    act(() => priceControl()?.setValue('1.25'));
    expect(requestedAmount()).toBe('35');
    expect(priceControl()?.priceAmount).toBe('35 XCH');

    // Clearing the price keeps the amount, but hides it as the price's amount.
    act(() => priceControl()?.setValue(''));
    expect(requestedAmount()).toBe('35');
    expect(priceControl()?.priceAmount).toBeNull();
  });

  it('fills in the defaults on the first change to a new offer', () => {
    renderPage();
    act(() => selectors.offer?.setAssets(tokens(USDC, '28')));
    expect(stored()).toMatchObject({
      offered: tokens(USDC, '28'),
      requested: { tokens: [], nfts: [], options: [] },
      fee: '',
      expiration: null,
      splitNftOffers: false,
    });
    expect(typeof stored()?.preSplit).toBe('boolean');
  });

  it('keeps an entered requested amount when switching to a price', () => {
    renderSwap('', '5');
    act(() => priceControl()?.setByPrice(true));
    expect(requestedAmount()).toBe('5');

    act(() => priceControl()?.setByPrice(false));
    expect(stored()?.price).toBeNull();
    expect(requestedAmount()).toBe('5');
  });

  it('stops pricing when the requested token is removed', () => {
    renderSwap('28', '33.6', { value: '1.2', quoteIsRequested: true });
    act(() =>
      selectors.requested?.setAssets({ tokens: [], nfts: [], options: [] }),
    );
    expect(stored()?.price).toBeNull();
  });

  it('keeps an amount typed while a second token hid the price', () => {
    renderSwap('28', '33.6', { value: '1.2', quoteIsRequested: true });
    const second = { asset_id: 'b'.repeat(64), amount: '' };
    const request = (...rows: Assets['tokens']) =>
      act(() =>
        selectors.requested?.setAssets({ tokens: rows, nfts: [], options: [] }),
      );
    request({ asset_id: null, amount: '33.6' }, second);
    request({ asset_id: null, amount: '50' }, second);
    request({ asset_id: null, amount: '50' });

    expect(requestedAmount()).toBe('50');
    expect(priceControl()?.byPrice).toBe(false);
  });

  it("doesn't refill the amount when the requested token changes", () => {
    renderSwap('28', '33.6', { value: '1.2', quoteIsRequested: true });
    act(() => selectors.requested?.setAssets(tokens('b'.repeat(64), '')));
    expect(requestedAmount()).toBe('');
    expect(stored()?.price).toBeNull();
  });

  it('follows the exact amounts a price came from', () => {
    renderSwap('3', '1');
    act(() => priceControl()?.setByPrice(true));
    expect(priceControl()?.value).toBe('0.333333333333');
    act(() => selectors.offer?.setAssets(tokens(USDC, '6')));
    expect(requestedAmount()).toBe('2');
  });

  it('turns the price round without changing the amounts', () => {
    renderSwap('28', '33.6');
    act(() => priceControl()?.setByPrice(true));
    expect(priceControl()).toMatchObject({
      value: '1.2',
      unit: 'XCH per aaaa...aaaa',
    });
    act(() => priceControl()?.flip());
    expect(priceControl()).toMatchObject({
      value: '0.833333333333',
      unit: 'aaaa...aaaa per XCH',
    });
    expect(requestedAmount()).toBe('33.6');
    act(() => priceControl()?.flip());
    expect(priceControl()?.value).toBe('1.2');
    expect(requestedAmount()).toBe('33.6');
  });

  it('follows a price typed over one the amounts gave', () => {
    renderSwap('28', '33.6');
    act(() => priceControl()?.setByPrice(true));
    act(() => priceControl()?.setValue('1.25'));
    expect(requestedAmount()).toBe('35');

    act(() => priceControl()?.flip());
    expect(priceControl()?.value).toBe('0.8');
    act(() => priceControl()?.setValue('0.5'));
    expect(requestedAmount()).toBe('56');
  });

  it("doesn't fill in an empty price when it's turned round", () => {
    renderSwap('28', '33.6', { value: '1.2', quoteIsRequested: true });
    act(() => priceControl()?.setValue(''));
    act(() => selectors.offer?.setAssets(tokens(USDC, '10')));
    act(() => priceControl()?.flip());
    expect(priceControl()).toMatchObject({
      value: '',
      unit: 'aaaa...aaaa per XCH',
    });
  });

  it('prices an XCH offer in XCH', () => {
    renderSwap('', '');
    act(() => {
      selectors.offer?.setAssets(tokens(null, '10'));
      selectors.requested?.setAssets(tokens(USDC, ''));
    });
    act(() => priceControl()?.setByPrice(true));
    expect(priceControl()?.unit).toBe('XCH per aaaa...aaaa');

    // 10 XCH at 2 XCH each asks for 5.
    act(() => priceControl()?.setValue('2'));
    expect(requestedAmount()).toBe('5');
  });

  it('applies every change made in one event', () => {
    renderSwap('28', '', { value: '1.2', quoteIsRequested: true });
    act(() => {
      selectors.offer?.setAssets(tokens(USDC, '10'));
      selectors.requested?.setAssets({
        ...tokens(null, ''),
        nfts: [''],
      });
    });
    expect(stored()?.offered.tokens[0].amount).toBe('10');
    expect(stored()?.requested.nfts).toEqual(['']);
    expect(requestedAmount()).toBe('12');
  });

  it("won't make a priced offer without a price above zero", () => {
    renderSwap('28', '33.6', { value: '', quoteIsRequested: true });
    fireEvent.click(screen.getByRole('button', { name: 'Create Offer' }));
    expect(addError).toHaveBeenCalledWith({
      kind: 'invalid',
      reason: 'Enter a price above zero.',
    });
  });
});
