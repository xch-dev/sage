import { commands } from '@/bindings';
import { stateSwapTokens, SwapPrice } from '@/lib/offerPrice';
import { formatAddress } from '@/lib/utils';
import { OfferState, useWalletState } from '@/state';
import BigNumber from 'bignumber.js';
import { useEffect, useState } from 'react';

type Units = Record<string, string>;

const unitKey = (assetId: string | null) => assetId ?? 'xch';

/** The token swap an offer being made is, with the tokens' names, or null if it isn't one. */
export function useStateSwap(
  state: Pick<OfferState, 'offered' | 'requested'>,
): {
  /** Whether the offer trades one token for another, whatever the amounts. */
  isSwap: boolean;
  offeredAssetId: string | null;
  requestedAssetId: string | null;
  offeredUnit: string;
  requestedUnit: string;
  /** Null until both amounts are above zero. */
  swap: SwapPrice | null;
} {
  const tokens = stateSwapTokens(state);
  const offeredAssetId = tokens?.offered.asset_id ?? null;
  const requestedAssetId = tokens?.requested.asset_id ?? null;
  const [units, setUnits] = useState<Units>({});

  const isSwap = tokens !== null;

  useEffect(() => {
    if (!isSwap) return;
    let cancelled = false;

    for (const assetId of [offeredAssetId, requestedAssetId]) {
      commands
        .getToken({ asset_id: assetId })
        .then(({ token }) => {
          const unit = token?.ticker ?? token?.name;
          if (!cancelled && unit) {
            setUnits((units) => ({ ...units, [unitKey(assetId)]: unit }));
          }
        })
        .catch(() => {
          // The token stays unnamed
        });
    }

    return () => {
      cancelled = true;
    };
  }, [isSwap, offeredAssetId, requestedAssetId]);

  // A token without a ticker or name, or one the wallet hasn't seen yet, goes
  // by its shortened asset ID, as the offer rows show it.
  const xchUnit = useWalletState().sync.unit.ticker;
  const fallbackUnit = (assetId: string | null) =>
    assetId === null ? xchUnit : formatAddress(assetId, 4);
  const offeredUnit =
    units[unitKey(offeredAssetId)] ?? fallbackUnit(offeredAssetId);
  const requestedUnit =
    units[unitKey(requestedAssetId)] ?? fallbackUnit(requestedAssetId);

  const offered = BigNumber(tokens?.offered.amount.toString() || 0);
  const requested = BigNumber(tokens?.requested.amount.toString() || 0);
  const swap =
    tokens && offered.gt(0) && requested.gt(0)
      ? {
          offered: {
            assetId: offeredAssetId,
            amount: offered,
            unit: offeredUnit,
          },
          requested: {
            assetId: requestedAssetId,
            amount: requested,
            unit: requestedUnit,
          },
        }
      : null;

  return {
    isSwap,
    offeredAssetId,
    requestedAssetId,
    offeredUnit,
    requestedUnit,
    swap,
  };
}
