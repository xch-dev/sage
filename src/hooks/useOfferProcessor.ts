import { commands, MakeOfferResponse, OfferAmount } from '@/bindings';
import { useWallet } from '@/contexts/WalletContext';
import { useBiometric } from '@/hooks/useBiometric';
import { futureExpirationTimestamp } from '@/lib/expiration';
import { feeParams } from '@/lib/fees';
import { canBePartialOffer } from '@/lib/partialOffers';
import { toMojos } from '@/lib/utils';
import { OfferState, useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { useCallback, useRef, useState } from 'react';

export interface CreatedOffer {
  offer: string;
  offerId: string;
  /** Whether the offer's coins are still being split, so it can't be shared yet. */
  isPending: boolean;
}

interface UseOfferProcessorProps {
  offerState: OfferState;
  splitNftOffers: boolean;
  /** The fee for splitting the offered coins to the exact amounts, or setting them aside if the
   *  wallet is a vault, if they should be. */
  preSplitFee: string | null;
  onProcessingEnd?: () => void; // Callback for when offer processing (success or fail) is done
  onProgress?: (index: number) => void; // Callback for progress updates
}

interface UseOfferProcessorReturn {
  createdOffers: CreatedOffer[];
  isProcessing: boolean;
  processOffer: () => Promise<void>;
  clearProcessedOffers: () => void;
  cancelProcessing: () => void;
}

export function useOfferProcessor({
  offerState,
  splitNftOffers,
  preSplitFee,
  onProcessingEnd,
  onProgress,
}: UseOfferProcessorProps): UseOfferProcessorReturn {
  const walletState = useWalletState();
  const { isVault } = useWallet();
  const { promptIfEnabled } = useBiometric();
  const [createdOffers, setCreatedOffers] = useState<CreatedOffer[]>([]);
  const [isProcessing, setIsProcessing] = useState(false);
  const isCancelled = useRef(false);

  const clearProcessedOffers = useCallback(() => {
    setCreatedOffers([]);
  }, []);

  const cancelProcessing = useCallback(() => {
    isCancelled.current = true;
    setIsProcessing(false);
    onProcessingEnd?.();
  }, [onProcessingEnd]);

  const processOffer = useCallback(async () => {
    setIsProcessing(true);
    isCancelled.current = false;
    setCreatedOffers([]);

    let expiresAtSecond: number | null = null;
    if (offerState.expiration !== null) {
      expiresAtSecond = futureExpirationTimestamp(offerState.expiration);
    }

    if (!(await promptIfEnabled())) {
      throw new Error(t`Biometric authentication failed or was cancelled`);
    }

    const offeredTokens = offerState.offered.tokens.map((token) => ({
      asset_id: token.asset_id,
      amount: toMojos(token.amount.toString(), token.asset_id ? 3 : 12),
    }));

    const requestedTokens = offerState.requested.tokens.map((token) => ({
      hidden_puzzle_hash: token.hidden_puzzle_hash,
      asset_id: token.asset_id,
      amount: toMojos(token.amount.toString(), token.asset_id ? 3 : 12),
    }));

    const fee = toMojos(
      (offerState.fee || '0').toString(),
      walletState.sync.unit.precision,
    );

    // What was chosen is said outright, since a vault would do something else by default.
    const vaultParams = isVault
      ? {
          never_expires: expiresAtSecond === null,
          reserve_coins: preSplitFee !== null,
        }
      : {};

    const createdOffer = (data: MakeOfferResponse): CreatedOffer => ({
      offer: data.offer,
      offerId: data.offer_id,
      isPending: data.pre_split_transaction_id !== null,
    });

    try {
      // The coin splitting transaction is complete on its own, so its fee can be calculated
      // from its cost, unlike the offer's.
      const preSplit =
        preSplitFee === null
          ? null
          : await feeParams(preSplitFee, walletState.sync.unit.precision);
      const pre_split_fee = preSplit?.fee ?? null;
      const pre_split_fee_per_cost = preSplit?.fee_per_cost ?? null;

      if (
        offerState.partial &&
        canBePartialOffer(offerState.offered, offerState.requested)
      ) {
        onProgress?.(0);

        const [requested] = offerState.requested.tokens;
        const requestedPrecision = requested.asset_id ? 3 : 12;
        const minAmount = offerState.partialMinAmount?.trim();
        const requiredFee = offerState.partialRequiredFee?.trim();

        const data = await commands.makePartialOffer({
          require_explicit_terms: true,
          offered_asset: offeredTokens[0],
          requested_asset: requestedTokens[0],
          min_requested_amount: minAmount
            ? toMojos(minAmount, requestedPrecision)
            : null,
          required_fee: requiredFee
            ? toMojos(requiredFee, walletState.sync.unit.precision)
            : null,
          expires_at_second: expiresAtSecond,
          fee,
        });

        // The offer can't be filled until the transaction that locks its funds is confirmed.
        if (!isCancelled.current) {
          setCreatedOffers([
            { offer: data.offer, offerId: data.offer_id, isPending: true },
          ]);
        }
      } else if (
        splitNftOffers &&
        offerState.offered.nfts.filter((n) => n).length > 1
      ) {
        const newOffers: CreatedOffer[] = [];
        const nfts = offerState.offered.nfts.filter((n) => n);

        for (const [index, nft] of nfts.entries()) {
          if (isCancelled.current) {
            break;
          }

          onProgress?.(index);

          const offeredAssets: OfferAmount[] = [
            ...offeredTokens,
            { asset_id: nft, amount: 1 },
            ...offerState.offered.options.map((option) => ({
              asset_id: option,
              amount: 1,
            })),
          ];

          const requestedAssets: OfferAmount[] = [
            ...requestedTokens,
            ...offerState.requested.nfts.map((nft) => ({
              asset_id: nft,
              amount: 1,
            })),
            ...offerState.requested.options.map((option) => ({
              asset_id: option,
              amount: 1,
            })),
          ];

          const data = await commands.makeOffer({
            require_explicit_terms: true,
            offered_assets: offeredAssets,
            requested_assets: requestedAssets,
            fee,
            expires_at_second: expiresAtSecond,
            pre_split_fee,
            pre_split_fee_per_cost,
            ...vaultParams,
          });
          if (!isCancelled.current) {
            newOffers.push(createdOffer(data));
          }
        }
        if (!isCancelled.current) {
          setCreatedOffers(newOffers);
        }
      } else {
        onProgress?.(0);

        const offeredAssets: OfferAmount[] = [
          ...offeredTokens,
          ...offerState.offered.nfts.map((nft) => ({
            asset_id: nft,
            amount: 1,
          })),
          ...offerState.offered.options.map((option) => ({
            asset_id: option,
            amount: 1,
          })),
        ];

        const requestedAssets: OfferAmount[] = [
          ...requestedTokens,
          ...offerState.requested.nfts.map((nft) => ({
            asset_id: nft,
            amount: 1,
          })),
          ...offerState.requested.options.map((option) => ({
            asset_id: option,
            amount: 1,
          })),
        ];

        const data = await commands.makeOffer({
          require_explicit_terms: true,
          offered_assets: offeredAssets,
          requested_assets: requestedAssets,
          fee,
          expires_at_second: expiresAtSecond,
          pre_split_fee,
          pre_split_fee_per_cost,
          ...vaultParams,
        });
        if (!isCancelled.current) {
          setCreatedOffers([createdOffer(data)]);
        }
      }
    } catch (err) {
      if (!isCancelled.current) {
        throw err;
      }
    } finally {
      if (!isCancelled.current) {
        setIsProcessing(false);
        onProcessingEnd?.();
      }
    }
  }, [
    offerState,
    splitNftOffers,
    preSplitFee,
    isVault,
    walletState.sync.unit.precision,
    promptIfEnabled,
    onProcessingEnd,
    onProgress,
  ]);

  return {
    createdOffers,
    isProcessing,
    processOffer,
    clearProcessedOffers,
    cancelProcessing,
  };
}
