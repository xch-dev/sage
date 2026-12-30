// @vitest-environment jsdom

import { OfferRecord } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { ReactNode } from 'react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { OfferRowCard } from './OfferRowCard';

const { writeText, addError, success } = vi.hoisted(() => ({
  writeText: vi.fn(),
  addError: vi.fn(),
  success: vi.fn(),
}));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText }));
vi.mock('react-toastify', () => ({ toast: { success } }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => ({}) }));
vi.mock('@/lib/partialOffers', () => ({
  canCancelOffer: () => true,
  canDeleteOffer: () => true,
  isPartialOffer: () => false,
}));
vi.mock('@/lib/offers', () => ({ deleteOffers: vi.fn() }));
vi.mock('@/components/dialogs/CancelOffersFlow', () => ({
  CancelOffersFlow: () => null,
}));
vi.mock('@/components/dialogs/DeleteOfferDialog', () => ({
  DeleteOfferDialog: () => null,
}));
vi.mock('@/components/PartialOfferProgress', () => ({
  partialCancelText: () => '',
}));
vi.mock('@/components/OfferSummaryCard', () => ({
  OfferSummaryCard: ({ content }: { content: ReactNode }) => content,
}));
vi.mock('@/components/OfferTileCard', () => ({
  OfferTileCard: () => null,
  offerSummaryLabel: () => '',
}));
vi.mock('@/components/SelectableCard', () => ({
  SelectableCard: ({ children }: { children: ReactNode }) => children,
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

async function choose(name: string) {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <OfferRowCard
          record={{ offer: 'offer1abc', offer_id: 'id' } as OfferRecord}
          refresh={vi.fn()}
          onSubmitToSplash={vi.fn()}
        />
      </MemoryRouter>
    </I18nProvider>,
  );
  fireEvent.keyDown(screen.getByRole('button'), { key: 'Enter' });
  fireEvent.click(await screen.findByRole('menuitem', { name }));
}

it.each([
  ['Copy', 'offer1abc', 'Offer copied to clipboard'],
  ['Copy ID', 'id', 'Offer ID copied to clipboard'],
])('says what "%s" copied', async (name, text, message) => {
  writeText.mockResolvedValue(undefined);
  await choose(name);
  await waitFor(() => expect(success).toHaveBeenCalledWith(message));
  expect(writeText).toHaveBeenCalledWith(text);
});

it("doesn't say an offer is copied when it isn't", async () => {
  writeText.mockRejectedValue(new Error('No clipboard'));
  await choose('Copy');
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(success).not.toHaveBeenCalled();
});
