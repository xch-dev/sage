import {
  commands,
  OfferHandleNft,
  OfferRecordStatus,
  OfferSummary,
  TakeOfferResponse,
} from '@/bindings';
import ConfirmationDialog from '@/components/ConfirmationDialog';
import { TakeOfferConfirmation } from '@/components/confirmations/TakeOfferConfirmation';
import Container from '@/components/Container';
import { DeepLinkNotice } from '@/components/DeepLinkNotice';
import Header from '@/components/Header';
import { Loading } from '@/components/Loading';
import { NumberFormat } from '@/components/NumberFormat';
import { unverifiedTrade } from '@/components/TakeOfferAmounts';
import { OfferCard } from '@/components/OfferCard';
import { OfferExpiredWarning } from '@/components/OfferExpiredWarning';
import { PartialOfferFeeNote } from '@/components/PartialOfferFeeNote';
import {
  isOfferHandleBlocked,
  OfferHandleNftWarning,
} from '@/components/OfferHandleNftWarning';
import { ReadOnlyButton } from '@/components/ReadOnlyButton';
import { Button } from '@/components/ui/button';
import { Label } from '@/components/ui/label';
import { FeeAmountInput, TokenAmountInput } from '@/components/ui/masked-input';
import { CustomError } from '@/contexts/ErrorContext';
import { useWallet } from '@/contexts/WalletContext';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { useOfferExpired } from '@/hooks/useOfferExpired';
import { hasOfferExpired } from '@/lib/expiration';
import { feeParams, isAutoFee } from '@/lib/fees';
import { resolveOfferData } from '@/lib/offerData';
import { partialOfferedAmount } from '@/lib/partialOffers';
import { fromMojos, toMojos } from '@/lib/utils';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { useCallback, useEffect, useState } from 'react';
import { useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { useNetwork } from '@/hooks/useNetwork';

export function Offer() {
  const { offer } = useParams();
  const { addError } = useErrors();
  const { isReadOnly } = useWallet();
  const { promptIfEnabled } = useBiometric();
  const walletState = useWalletState();
  const navigate = useNavigate();
  const [searchParams] = useSearchParams();

  const [isLoading, setIsLoading] = useState(true);
  const [loadingStatus, setLoadingStatus] = useState(t`Initializing...`);
  const [summary, setSummary] = useState<OfferSummary | null>(null);
  const [status, setStatus] = useState<OfferRecordStatus | null>(null);
  const [handleNfts, setHandleNfts] = useState<OfferHandleNft[]>([]);
  const [response, setResponse] = useState<TakeOfferResponse | null>(null);
  // Prefilled from the URL (e.g. deep links); the route remounts per URL
  const [fee, setFee] = useState(() => {
    const feeMojos = searchParams.get('fee');
    return feeMojos
      ? fromMojos(feeMojos, walletState.sync.unit.precision).toString()
      : '';
  });
  // How much of a partial offer's requested asset to pay, or all that's left if empty.
  const [fillAmount, setFillAmount] = useState('');
  const [resolvedOffer, setResolvedOffer] = useState<string | null>(null);
  const { isTestnet } = useNetwork();

  const resolveOffer = useCallback(async () => {
    if (!offer) return;

    setIsLoading(true);
    setLoadingStatus(t`Fetching offer details...`);

    try {
      const resolvedOffer = await resolveOfferData(offer, isTestnet);
      setResolvedOffer(resolvedOffer);

      const data = await commands.viewOffer({ offer: resolvedOffer });
      setSummary(data.offer);
      setStatus(data.status);
      setHandleNfts(data.handle_nfts ?? []);
      setLoadingStatus(t`Processing offer data...`);
    } catch (error) {
      addError(error as CustomError);
      navigate('/offers');
    } finally {
      setIsLoading(false);
    }
  }, [offer, isTestnet, addError, navigate]);

  useEffect(() => {
    resolveOffer();
  }, [resolveOffer]);

  const importOffer = async () => {
    if (!resolvedOffer) return;

    try {
      await commands.importOffer({ offer: resolvedOffer });
      navigate('/offers');
    } catch (error) {
      addError(error as CustomError);
    }
  };

  // The status is from when the offer was loaded, so the expiry is also
  // watched while the page is open.
  const reachedExpiry = useOfferExpired(summary?.expiration_timestamp);
  const isExpired = status === 'expired' || reachedExpiry;
  const shownStatus = isExpired && status === 'active' ? 'expired' : status;

  const partial = summary?.partial ?? null;
  const requestedAsset = summary?.taker[0]?.asset;
  const offeredAsset = summary?.maker[0]?.asset;
  const remainingRequested =
    partial?.remaining_requested_amount != null
      ? BigNumber(partial.remaining_requested_amount)
      : null;
  const fillMojos =
    partial && requestedAsset
      ? fillAmount.trim() === ''
        ? remainingRequested
        : BigNumber(toMojos(fillAmount, requestedAsset.precision))
      : null;
  const fillReceives =
    partial && fillMojos ? partialOfferedAmount(partial, fillMojos) : null;
  const fillError =
    partial && fillMojos && remainingRequested
      ? !fillMojos.isInteger() || fillMojos.lte(0)
        ? t`Enter an amount to pay.`
        : fillMojos.gt(remainingRequested)
          ? t`This is more than the offer has left.`
          : partial.min_requested_amount !== null &&
              fillMojos.lt(partial.min_requested_amount)
            ? t`This is less than the offer's smallest fill.`
            : null
      : null;

  // A fill pays and receives only part of what the offer has in total.
  const takenSummary: OfferSummary | null =
    summary && partial && fillMojos && fillReceives
      ? {
          ...summary,
          taker: summary.taker.map((asset) => ({
            ...asset,
            amount: fillMojos.toString(),
          })),
          maker: summary.maker.map((asset) => ({
            ...asset,
            amount: fillReceives.toString(),
          })),
        }
      : null;

  const take = async () => {
    if (!resolvedOffer || !summary || unverifiedTrade(summary)) return;

    // Checked here as well as on the button, since Enter in an input also
    // takes the offer, and the button may not have updated yet. The wallet
    // checks it again before signing.
    if (status === 'expired' || hasOfferExpired(summary.expiration_timestamp)) {
      addError({
        kind: 'invalid',
        reason: t`This offer has expired, so it can no longer be taken.`,
      });
      return;
    }

    if (partial && (fillError || !fillMojos)) {
      addError({
        kind: 'invalid',
        reason: fillError ?? t`This offer's terms aren't known.`,
      });
      return;
    }

    // Taking an offer signs inline, so there is no unsigned bundle to export.
    // Guarded here as well as on the button, since Enter in the fee input
    // also triggers this.
    if (isReadOnly) return;

    if (isOfferHandleBlocked(handleNfts)) return;

    // Check for expired options in the offered side (maker)
    const currentTime = Math.floor(Date.now() / 1000);
    const expiredOptions = summary.maker
      .filter((asset) => asset.option_assets)
      .filter(
        (asset) =>
          asset.option_assets &&
          asset.option_assets.expiration_seconds < currentTime,
      );

    if (expiredOptions.length > 0) {
      addError({
        kind: 'internal',
        reason: t`This offer contains expired options and cannot be taken.`,
      });
      return;
    }

    // takeOffer signs before the confirmation dialog, which only prompts when
    // it does the signing itself, so ask here
    if (!(await promptIfEnabled())) return;

    try {
      const result = await commands.takeOffer({
        offer: resolvedOffer,
        amount: partial && fillMojos ? fillMojos.toString() : null,
        ...(await feeParams(fee, walletState.sync.unit.precision)),
      });
      setResponse(result);
    } catch (error) {
      addError(error as CustomError);
    }
  };

  return (
    <>
      <Header title='View Offer' />

      <Container>
        <DeepLinkNotice className='mb-4' />
        {isLoading ? (
          <Loading className='my-8' text={loadingStatus} />
        ) : (
          summary && (
            <>
              <OfferCard
                taking
                status={shownStatus ?? undefined}
                summary={summary}
                content={
                  <div className='flex flex-col space-y-1.5'>
                    {partial && requestedAsset && remainingRequested && (
                      <div className='flex flex-col space-y-1.5 pb-2'>
                        <Label htmlFor='fill-amount'>
                          <Trans>Amount to pay</Trans>
                        </Label>
                        <TokenAmountInput
                          id='fill-amount'
                          precision={requestedAsset.precision}
                          ticker={requestedAsset.ticker}
                          hideMaxButton
                          placeholder={fromMojos(
                            remainingRequested,
                            requestedAsset.precision,
                          ).toString()}
                          value={fillAmount}
                          onValueChange={(values) =>
                            setFillAmount(values.value)
                          }
                        />
                        {fillError ? (
                          <p className='text-sm text-destructive' role='alert'>
                            {fillError}
                          </p>
                        ) : (
                          fillReceives &&
                          offeredAsset && (
                            <p className='text-sm text-muted-foreground'>
                              <Trans>You receive</Trans>{' '}
                              <NumberFormat
                                value={fromMojos(
                                  fillReceives,
                                  offeredAsset.precision,
                                )}
                                minimumFractionDigits={0}
                                maximumFractionDigits={offeredAsset.precision}
                              />{' '}
                              {offeredAsset.ticker ?? offeredAsset.name}
                            </p>
                          )
                        )}
                        <p className='text-xs text-muted-foreground'>
                          <Trans>
                            Leave this empty to take everything that&apos;s
                            left.
                          </Trans>
                        </p>
                      </div>
                    )}
                    <Label htmlFor='fee'>
                      <Trans>Network Fee</Trans>
                    </Label>
                    <FeeAmountInput
                      id='fee'
                      className='pr-12'
                      value={fee}
                      onValueChange={(values) => setFee(values.value)}
                      onKeyDown={(event) => {
                        if (event.key === 'Enter') {
                          event.preventDefault();
                          take();
                        }
                      }}
                    />
                    {partial && (
                      <PartialOfferFeeNote
                        partial={partial}
                        feeMojos={
                          isAutoFee(fee)
                            ? null
                            : toMojos(
                                fee || '0',
                                walletState.sync.unit.precision,
                              )
                        }
                      />
                    )}
                  </div>
                }
              />

              {isExpired && <OfferExpiredWarning className='mt-4' />}

              <OfferHandleNftWarning handleNfts={handleNfts} className='mt-4' />

              <div className='mt-4 flex gap-2'>
                <Button variant='outline' onClick={importOffer}>
                  <Trans>Import Offer</Trans>
                </Button>

                <ReadOnlyButton
                  requiresSigning
                  onClick={take}
                  disabled={
                    unverifiedTrade(summary) ||
                    status === 'completed' ||
                    status === 'cancelled' ||
                    isExpired ||
                    fillError !== null ||
                    isOfferHandleBlocked(handleNfts)
                  }
                >
                  <Trans>Take Offer</Trans>
                </ReadOnlyButton>
              </div>
            </>
          )
        )}
      </Container>

      <ConfirmationDialog
        showRecipientDetails={false}
        response={response}
        close={() => setResponse(null)}
        onConfirm={() => navigate('/')}
        additionalData={{
          title: t`Take Offer`,
          content: response && summary && (
            <TakeOfferConfirmation offer={takenSummary ?? summary} />
          ),
        }}
      />
    </>
  );
}
