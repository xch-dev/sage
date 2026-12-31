// @vitest-environment jsdom

import type { OfferRecord } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { ReactNode } from 'react';
import { bech32m } from 'bech32';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

vi.mock('@/bindings', () => ({
  commands: { getCats: () => Promise.resolve({ cats: [] }) },
}));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { precision: 12, ticker: 'XCH' } } }),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ isTransactionDisabled: false }),
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: vi.fn() }),
}));
vi.mock('@/hooks/useNetwork', () => ({
  useNetwork: () => ({ isTestnet: false }),
}));
vi.mock('@/lib/marketplaces', () => ({ marketplaces: [] }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText: vi.fn() }));
vi.mock('@buildyourwebapp/tauri-plugin-sharesheet', () => ({
  shareText: vi.fn(),
}));
vi.mock('@/components/Assets', () => ({ Assets: () => null }));
vi.mock('@/components/MarketplaceCard', () => ({
  MarketplaceCard: () => null,
}));
vi.mock('@/components/OfferSummaryCard', () => ({
  OfferSummaryCard: ({ content }: { content: ReactNode }) => content,
}));
vi.mock('@/components/dialogs/CancelOffersFlow', () => ({
  CancelOffersFlow: () => null,
}));
vi.mock('@/components/dialogs/DeleteOfferDialog', () => ({
  DeleteOfferDialog: () => null,
}));

// Radix's menu needs pointer APIs that jsdom doesn't have, so it's always open.
vi.mock('@/components/ui/dropdown-menu', () => {
  const Pass = ({ children }: { children?: ReactNode }) => <>{children}</>;
  return {
    DropdownMenu: Pass,
    DropdownMenuContent: Pass,
    DropdownMenuGroup: Pass,
    DropdownMenuSeparator: Pass,
    DropdownMenuTrigger: Pass,
    DropdownMenuItem: (props: React.ComponentProps<'button'>) => (
      <button type='button' {...props} />
    ),
  };
});

vi.mock('@/components/dialogs/SubmitToSplashDialog', () => ({
  SubmitToSplashDialog: (props: { open: boolean; offerIds: string[] }) =>
    props.open ? <div role='dialog'>{props.offerIds.join()}</div> : null,
}));

import { OfferCard } from './OfferCard';
import { OfferRowCard } from './OfferRowCard';

function record(status: OfferRecord['status']): OfferRecord {
  return {
    offer_id: 'abc',
    offer: 'offer1abc',
    status,
    kind: 'normal',
    creation_timestamp: 0,
    summary: {
      fee: 0,
      maker: [],
      taker: [{ asset: { kind: 'token' }, amount: 1 }],
      expiration_height: null,
      expiration_timestamp: null,
    },
  } as unknown as OfferRecord;
}

function wrap(children: ReactNode) {
  return (
    <I18nProvider i18n={i18n}>
      <MemoryRouter>{children}</MemoryRouter>
    </I18nProvider>
  );
}

const onSubmitToSplash = vi.fn();

const row = (status: OfferRecord['status']) =>
  wrap(
    <OfferRowCard
      record={record(status)}
      refresh={vi.fn()}
      onSubmitToSplash={onSubmitToSplash}
    />,
  );

function card(status: OfferRecord['status'], offerId?: string) {
  const { offer, summary } = record(status);
  return wrap(
    <OfferCard
      offerId={offerId}
      offer={offer}
      status={status}
      summary={summary}
    />,
  );
}

const action = () =>
  screen.queryByRole<HTMLButtonElement>('button', { name: 'Submit to Splash' });

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

describe('the Submit to Splash actions', () => {
  it('asks the list to submit an offer', () => {
    render(row('active'));
    expect(onSubmitToSplash).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Submit to Splash' }));

    expect(onSubmitToSplash).toHaveBeenCalledOnce();
  });

  it('asks about that offer from the details', () => {
    render(card('active', 'abc'));
    expect(screen.queryByRole('dialog')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Submit to Splash' }));

    expect(screen.getByRole('dialog').textContent).toBe('abc');
  });

  it('is disabled in the list for an offer that is over', () => {
    render(row('completed'));

    expect(action()?.disabled).toBe(true);
  });

  it('is left out of the details of an offer that is over or not saved', () => {
    render(card('completed', 'abc'));
    expect(action()).toBeNull();

    cleanup();
    render(card('active'));
    expect(action()).toBeNull();
  });

  it('keeps the dialog open if the offer is taken meanwhile', () => {
    const { rerender } = render(card('active', 'abc'));
    fireEvent.click(screen.getByRole('button', { name: 'Submit to Splash' }));
    rerender(card('completed', 'abc'));

    expect(action()).toBeNull();
    expect(screen.getByRole('dialog').textContent).toBe('abc');
  });
});

describe('the Copy Sage link action', () => {
  const show = (offer: string) =>
    render(
      wrap(
        <OfferRowCard
          record={{ ...record('active'), offer }}
          refresh={vi.fn()}
          onSubmitToSplash={onSubmitToSplash}
        />,
      ),
    );
  const copy = () =>
    screen.getByRole<HTMLButtonElement>('button', { name: /Copy Sage link/ });
  const encode = (prefix: string, bytes: number) =>
    bech32m.encode(
      prefix,
      bech32m.toWords(new Uint8Array(bytes)),
      Number.MAX_SAFE_INTEGER,
    );

  it.each(['offer', 'partial'])('is available for %s strings', (prefix) => {
    show(encode(prefix, 40));
    expect(copy().disabled).toBe(false);
  });

  it('says when the offer is too large', () => {
    show(encode('offer', 10_000));
    expect(copy().disabled).toBe(true);
    screen.getByText('Too large for a link');
  });

  it('gives no size as the reason when the offer string is unknown', () => {
    show('');
    expect(copy().disabled).toBe(true);
    expect(screen.queryByText('Too large for a link')).toBeNull();
  });
});
