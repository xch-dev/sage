import { create } from 'zustand';
import {
  Amount,
  commands,
  events,
  GetSyncStatusResponse,
  WalletInfo,
} from './bindings';
import { CustomError } from './contexts/ErrorContext';
import { Expiration } from './lib/expiration';
import { clearFeeRates } from './lib/fees';

export interface WalletState {
  sync: GetSyncStatusResponse;
}

export interface AssetInput {
  xch: string;
  cats: CatInput[];
  nfts: string[];
}

export interface CatInput {
  assetId: string;
  amount: string;
}

export interface OfferState {
  offered: Assets;
  requested: Assets;
  fee: string;
  expiration: OfferExpiration | null;
  /** Make a separate offer for each offered NFT. */
  splitNftOffers: boolean;
  /** Split coins before making the offer, paying `preSplitFee`. */
  preSplit: boolean;
  preSplitFee: string;
  /** Set while a token swap is made by price; the requested amount follows it. */
  price?: OfferPriceInput | null;
  /** Make a partial offer, which can be taken a part at a time. */
  partial?: boolean;
  /** The least of the requested token that each fill of a partial offer must pay. */
  partialMinAmount?: string;
  /** The network fee that each fill of a partial offer must pay. */
  partialRequiredFee?: string;
}

export interface OfferPriceInput {
  value: string;
  /** The price is in requested units per offered unit, rather than the reverse. */
  quoteIsRequested: boolean;
  /** The amounts `value` was worked out from, since it's rounded. Unset once a price is typed. */
  amounts?: PriceAmounts;
}

export interface PriceAmounts {
  offered: string;
  requested: string;
}

export interface Assets {
  tokens: TokenAmount[];
  nfts: string[];
  options: string[];
}

export interface TokenAmount {
  asset_id: string | null;
  amount: Amount;
}

export type OfferExpiration = Expiration;

export interface ReturnValue {
  status: 'success' | 'completed' | 'cancelled';
  data?: string;
}

export interface NavigationStore {
  returnValues: Record<string, ReturnValue>;
  setReturnValue: (pageId: string, value: ReturnValue) => void;
}

export const useWalletState = create<WalletState>(() => defaultState());
export const useOfferState = create<OfferState | null>(() => null);
export const useNavigationStore = create<NavigationStore>((set) => ({
  returnValues: {},
  setReturnValue: (pageId, value) =>
    set((state) => ({
      returnValues: { ...state.returnValues, [pageId]: value },
    })),
}));

/**
 * Turns on one offer per NFT for the offer being made. It does nothing once
 * the offer has been cleared, since a partial state isn't a whole offer.
 */
export function splitOfferNfts() {
  useOfferState.setState(
    (state) => state && { ...state, splitNftOffers: true },
  );
}

export function clearState() {
  useWalletState.setState(defaultState());
  useOfferState.setState(null);
  clearFeeRates();
}

export async function fetchState() {
  await Promise.all([updateSyncStatus()]);
}

let updateSyncStatusPromise: Promise<void> | null = null;

export function updateSyncStatus() {
  // Prevent multiple concurrent calls
  if (updateSyncStatusPromise) {
    return;
  }

  updateSyncStatusPromise = commands
    .getWallet({})
    .then((data) => {
      // Only call getSyncStatus if a wallet is logged in
      if (data && data.wallet) {
        return commands.getSyncStatus({});
      }
      return null;
    })
    .then((sync) => {
      if (sync) {
        useWalletState.setState({ sync });
      }
    })
    .catch((error) => console.error(error))
    .finally(() => {
      updateSyncStatusPromise = null;
    });
}

events.syncEvent.listen((event) => {
  switch (event.payload.type) {
    case 'coin_state':
    case 'derivation':
    case 'puzzle_batch_synced':
    case 'nft_data':
      updateSyncStatus();
      break;
  }
});

export async function loginAndUpdateState(
  fingerprint: number,
  onError?: (error: CustomError) => void,
): Promise<void> {
  try {
    await commands.login({ fingerprint });
    await fetchState();
  } catch (error) {
    if (onError) {
      onError(error as CustomError);
    } else {
      console.error(error);
    }
    throw error;
  }
}

// Create a separate function to handle wallet state updates
let setWalletState: ((wallet: WalletInfo | null) => void) | null = null;

export function initializeWalletState(
  setter: (wallet: WalletInfo | null) => void,
) {
  setWalletState = setter;
}

export async function logoutAndUpdateState(): Promise<void> {
  await commands.logout({});
  clearState();
  if (setWalletState) {
    setWalletState(null);
  }
}

export function defaultState(): WalletState {
  return {
    sync: {
      receive_address: 'Unknown',
      burn_address: 'Unknown',
      selectable_balance: '0',
      unit: {
        ticker: 'XCH',
        precision: 12,
      },
      total_coins: 0,
      synced_coins: 0,
      unhardened_derivation_index: 0,
      hardened_derivation_index: 0,
      checked_files: 0,
      total_files: 0,
      database_size: 0,
    },
  };
}
