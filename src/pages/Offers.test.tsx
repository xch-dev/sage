// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { ReactNode } from 'react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeAll, expect, it, vi } from 'vitest';

const list = vi.hoisted(() => ({ offers: [] as { offer_id: string }[] }));

vi.mock('@/hooks/useOfferData', () => ({
  useOfferData: () => ({
    offers: list.offers,
    total: list.offers.length,
    isLoading: false,
    loaded: true,
    isPastEnd: false,
    isCurrent: true,
    refresh: vi.fn(),
  }),
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: vi.fn() }),
}));
vi.mock('@/hooks/useIntersectionObserver', () => ({
  useIntersectionObserver: vi.fn(),
}));
vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: () => ({}),
}));
vi.mock('@/state', () => ({ useOfferState: () => null }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('tauri-plugin-sage', () => ({
  getNdefPayloads: vi.fn(),
  isNdefAvailable: async () => false,
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/Container', () => ({
  default: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock('@/components/OfferOptions', () => ({ OfferOptions: () => null }));
vi.mock('@/components/Pagination', () => ({ Pagination: () => null }));
vi.mock('@/components/ReadOnlyButton', () => ({ ReadOnlyButton: () => null }));
vi.mock('@/components/vaults/ReservedCoins', () => ({
  ReservedCoins: () => null,
}));
vi.mock('@/components/OffersMultiSelectActions', () => ({
  OffersMultiSelectActions: () => null,
}));
vi.mock('@/components/dialogs/NfcScanDialog', () => ({
  NfcScanDialog: () => null,
}));
vi.mock('@/components/dialogs/ViewOfferDialog', () => ({
  ViewOfferDialog: () => null,
}));
vi.mock('@/components/OfferRowCard', () => ({
  OfferRowCard: (props: {
    record: { offer_id: string };
    onSubmitToSplash: () => void;
  }) => (
    <button type='button' onClick={props.onSubmitToSplash}>
      {props.record.offer_id}
    </button>
  ),
}));
vi.mock('@/components/dialogs/SubmitToSplashDialog', () => ({
  SubmitToSplashDialog: (props: {
    offerIds: string[];
    onOpenChange: (open: boolean) => void;
  }) => (
    <div role='dialog'>
      {props.offerIds.join()}
      <button type='button' onClick={() => props.onOpenChange(false)}>
        Close
      </button>
    </div>
  ),
}));

import { Offers } from './Offers';

const page = () => (
  <I18nProvider i18n={i18n}>
    <MemoryRouter>
      <Offers />
    </MemoryRouter>
  </I18nProvider>
);

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

it('keeps the Splash dialog open when its offer leaves the list', () => {
  list.offers = [{ offer_id: 'a' }, { offer_id: 'b' }];
  const { rerender } = render(page());
  expect(screen.queryByRole('dialog')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'b' }));

  // Someone takes it while it's being submitted.
  list.offers = [{ offer_id: 'a' }];
  rerender(page());
  expect(screen.queryByRole('button', { name: 'b' })).toBeNull();
  expect(screen.getByRole('dialog').textContent).toBe('bClose');

  fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  expect(screen.queryByRole('dialog')).toBeNull();
});
