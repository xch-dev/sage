// @vitest-environment jsdom

import type { CreatedOffer } from '@/hooks/useOfferProcessor';
import type { OfferState } from '@/state';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

const processor = vi.hoisted(() => ({
  createdOffers: [] as CreatedOffer[],
  isProcessing: false,
  processOffer: vi.fn(() => Promise.resolve()),
  clearProcessedOffers: vi.fn(),
  cancelProcessing: vi.fn(),
}));
const splash = vi.hoisted(() => ({
  props: null as { open: boolean; offerIds: string[] } | null,
}));

vi.mock('@/hooks/useOfferProcessor', () => ({
  useOfferProcessor: () => processor,
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: vi.fn() }),
}));
vi.mock('@/hooks/useNetwork', () => ({
  useNetwork: () => ({ isTestnet: false, isUnknown: false }),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ wallet: { fingerprint: 1 } }),
}));
vi.mock('@/lib/marketplaces', () => ({
  marketplaces: [
    {
      id: 'market',
      name: 'Market',
      isSupported: () => true,
      uploadToMarketplace: () => new Promise(() => undefined),
    },
  ],
}));
vi.mock('@/lib/pendingOfferUploads', () => ({
  queuePendingOfferUpload: vi.fn(),
}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));
vi.mock('@/components/dialogs/SubmitToSplashDialog', () => ({
  SubmitToSplashDialog: (props: { open: boolean; offerIds: string[] }) => {
    splash.props = props;
    return null;
  },
}));

import { OfferCreationProgressDialog } from './OfferCreationProgressDialog';

const created = (id: string, isPending = false): CreatedOffer => ({
  offer: `offer1${id}`,
  offerId: id,
  isPending,
});

function renderDialog(
  createdOffers: CreatedOffer[],
  requested = '1',
  requestedOptions: string[] = [],
  enabledMarketplaces: Record<string, boolean> = {},
) {
  processor.createdOffers = createdOffers;
  const assets = (amount: string) => ({
    tokens: [{ asset_id: null, amount }],
    nfts: [],
    options: [],
  });

  render(
    <I18nProvider i18n={i18n}>
      <OfferCreationProgressDialog
        open
        onOpenChange={vi.fn()}
        offerState={
          {
            offered: assets('1'),
            requested: { ...assets(requested), options: requestedOptions },
          } as unknown as OfferState
        }
        splitNftOffers={createdOffers.length > 1}
        preSplitFee={null}
        clearOfferState={vi.fn()}
        enabledMarketplaces={enabledMarketplaces}
      />
    </I18nProvider>,
  );
}

const submitButton = () =>
  screen.queryByRole('button', { name: 'Submit to Splash' });

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(() => {
  cleanup();
  processor.isProcessing = false;
  splash.props = null;
});

describe('OfferCreationProgressDialog and Splash', () => {
  it('offers to submit every offer that was created, but only when asked', () => {
    renderDialog([created('a'), created('b')]);
    expect(splash.props?.open).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: 'Submit to Splash' }));

    expect(splash.props?.open).toBe(true);
    expect(splash.props?.offerIds).toEqual(['a', 'b']);
  });

  it('waits until the offers are created', () => {
    processor.isProcessing = true;
    renderDialog([created('a')]);

    expect(submitButton()).toBeNull();
  });

  it('waits until the offers are uploaded to marketplaces', () => {
    renderDialog([created('a')], '1', [], { market: true });

    expect(submitButton()).toBeNull();
  });

  it('leaves out offers whose coins are still being split', () => {
    renderDialog([created('a', true)]);
    expect(submitButton()).toBeNull();

    cleanup();
    renderDialog([created('a'), created('b', true)]);
    expect(splash.props?.offerIds).toEqual(['a']);
  });

  it('includes offers that only request an option', () => {
    renderDialog([created('a')], '', ['option1abc']);

    expect(submitButton()).not.toBeNull();
  });

  it('leaves out offers that request nothing', () => {
    renderDialog([created('a')], '');

    expect(submitButton()).toBeNull();
  });
});
