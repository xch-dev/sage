import Container from '@/components/Container';
import { ExpirationInput } from '@/components/ExpirationInput';
import {
  OfferChoice,
  OfferSettingCard,
  OfferSidesDivider,
} from '@/components/OfferSettings';
import { MakeOfferConfirmationDialog } from '@/components/dialogs/MakeOfferConfirmationDialog';
import { OfferCreationProgressDialog } from '@/components/dialogs/OfferCreationProgressDialog';
import Header from '@/components/Header';
import { ReadOnlyButton } from '@/components/ReadOnlyButton';
import { AssetSelector } from '@/components/selectors/AssetSelector';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
import { Label } from '@/components/ui/label';
import { FeeAmountInput, TokenAmountInput } from '@/components/ui/masked-input';
import { useDefaultOfferExpiry } from '@/hooks/useDefaultOfferExpiry';
import { useErrors } from '@/hooks/useErrors';
import { useNowSeconds } from '@/hooks/useNowSeconds';
import { useOfferPriceControl } from '@/hooks/useOfferPriceControl';
import useOfferStateWithDefault from '@/hooks/useOfferStateWithDefault';
import { expirationError, futureExpirationTimestamp } from '@/lib/expiration';
import { applyOfferPrice, stateSwapTokens } from '@/lib/offerPrice';
import BigNumber from 'bignumber.js';
import { canBePartialOffer } from '@/lib/partialOffers';
import { OfferState, useOfferState, useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { HandCoins, Handshake } from 'lucide-react';
import { useState } from 'react';
import { useNavigate } from 'react-router-dom';

export function MakeOffer() {
  const [state, setStoredState] = useOfferStateWithDefault();
  // A swap made by price keeps its requested amount in step with the price.
  // Each change applies to the latest state, so two in one event both count.
  const setState = (newState: Partial<OfferState> | null) => {
    if (!newState) {
      setStoredState(null);
      return;
    }
    useOfferState.setState((current) =>
      applyOfferPrice({ ...(current ?? state), ...newState }),
    );
  };
  const isPriced = !!state.price && stateSwapTokens(state) !== null;
  const priceControl = useOfferPriceControl(state, setState);
  const { expiry } = useDefaultOfferExpiry();
  const navigate = useNavigate();
  const { addError } = useErrors();
  const now = useNowSeconds();
  // Kept in the offer state so they survive leaving the page, like the assets.
  const { splitNftOffers, preSplit, preSplitFee } = state;

  // Each separate NFT offer would split coins of its own, and the change from
  // one split can't be spent on the next offer until it's confirmed.
  const offeredNftCount = state.offered.nfts.filter((n) => n).length;
  const isSplittingNftOffers = splitNftOffers && offeredNftCount > 1;
  // A partial offer trades one token for another, and locks the exact amount on chain itself.
  const canBePartial = canBePartialOffer(state.offered, state.requested);
  const isPartial = (state.partial ?? false) && canBePartial;
  const isPreSplitting = preSplit && !isSplittingNftOffers && !isPartial;
  const walletState = useWalletState();
  // The toggle stays on while the assets change, but only applies while they allow it.
  const offerState = { ...state, partial: isPartial };
  const [isConfirmDialogOpen, setIsConfirmDialogOpen] = useState(false);
  const [isProgressDialogOpen, setIsProgressDialogOpen] = useState(false);
  const [enabledMarketplaces, setEnabledMarketplaces] = useState<
    Record<string, boolean>
  >({});

  const makeAction = () => {
    if (state.expiration !== null) {
      try {
        futureExpirationTimestamp(state.expiration);
      } catch (error) {
        addError({ kind: 'invalid', reason: (error as Error).message });
        return;
      }
    }

    if (isPriced && !BigNumber(state.price?.value || NaN).gt(0)) {
      addError({
        kind: 'invalid',
        reason: t`Enter a price above zero.`,
      });
      return;
    }

    for (const cat of [...state.offered.tokens, ...state.requested.tokens]) {
      const amount = parseFloat(cat.amount?.toString() || '');

      if (isNaN(amount) || amount <= 0) {
        addError({
          kind: 'invalid',
          reason: t`Tokens must have a positive amount.`,
        });
        return;
      }
    }

    const hasOfferedTokens = state.offered.tokens.length > 0;
    const hasOfferedNfts = state.offered.nfts.filter((n) => n).length > 0;
    const hasRequestedTokens = state.requested.tokens.length > 0;
    const hasRequestedNfts = state.requested.nfts.filter((n) => n).length > 0;
    const hasOfferedOptions = state.offered.options.filter((o) => o).length > 0;
    const hasRequestedOptions =
      state.requested.options.filter((o) => o).length > 0;

    if (!(
      hasOfferedTokens ||
      hasOfferedNfts ||
      hasRequestedTokens ||
      hasRequestedNfts ||
      hasOfferedOptions ||
      hasRequestedOptions
    )) {
      addError({
        kind: 'invalid',
        reason: t`Offer must include at least one offered or requested asset.`,
      });
      return;
    }

    if (
      !hasOfferedTokens &&
      !hasOfferedNfts &&
      !hasOfferedOptions &&
      parseFloat(state.fee || '0') === 0
    ) {
      addError({
        kind: 'invalid',
        reason: t`A request-only offer requires a network fee.`,
      });
      return;
    }

    if (isPartial) {
      const requested = parseFloat(state.requested.tokens[0].amount.toString());
      const minAmount = parseFloat(state.partialMinAmount || '0');

      if (minAmount > requested) {
        addError({
          kind: 'invalid',
          reason: t`The smallest fill can't be more than the requested amount.`,
        });
        return;
      }
    }

    setIsConfirmDialogOpen(true);
  };

  // The split fee as it was confirmed, with an automatic one fixed at the rate it was shown at.
  const [confirmedPreSplitFee, setConfirmedPreSplitFee] = useState<
    string | null
  >(null);

  const handleConfirm = (fee: string | null) => {
    setConfirmedPreSplitFee(fee);
    setIsProgressDialogOpen(true);
  };

  const handleProgressDialogClose = (isOpen: boolean) => {
    if (!isOpen) {
      setIsProgressDialogOpen(false);
    }
  };

  const invalid =
    state.expiration !== null &&
    expirationError(state.expiration, now) !== undefined;

  return (
    <>
      <Header title={t`New Offer`} />

      <Container>
        <div className='flex max-w-(--breakpoint-lg) flex-col gap-6'>
          <div className='flex flex-col lg:flex-row lg:items-stretch'>
            <Card className='min-w-0 lg:flex-1'>
              <CardHeader className='pb-4'>
                <CardTitle className='flex items-center text-lg'>
                  <HandCoins className='mr-2 h-5 w-5' aria-hidden='true' />
                  <Trans>You offer</Trans>
                </CardTitle>
              </CardHeader>
              <CardContent>
                <AssetSelector
                  offering
                  prefix='offer'
                  assets={state.offered}
                  setAssets={(assets) => setState({ offered: assets })}
                  emptyMessage={<Trans>Add the assets you are offering.</Trans>}
                  fee={state.fee}
                />
              </CardContent>
            </Card>

            <OfferSidesDivider />

            <Card className='min-w-0 lg:flex-1'>
              <CardHeader className='pb-4'>
                <CardTitle className='flex items-center text-lg'>
                  <Handshake className='mr-2 h-5 w-5' aria-hidden='true' />
                  <Trans>You request</Trans>
                </CardTitle>
              </CardHeader>
              <CardContent>
                <AssetSelector
                  prefix='requested'
                  assets={state.requested}
                  setAssets={(assets) => setState({ requested: assets })}
                  priceControl={priceControl}
                  emptyMessage={
                    <Trans>
                      Add the assets you are requesting, or leave this empty to
                      give the offered assets away.
                    </Trans>
                  }
                />
              </CardContent>
            </Card>
          </div>

          <div className='flex flex-col gap-3'>
            <h2 className='font-heading text-xl font-semibold tracking-tight'>
              <Trans>Offer Settings</Trans>
            </h2>

            <OfferSettingCard
              title={<Trans>Network Fee</Trans>}
              description={
                isPartial ? (
                  <Trans>
                    Paid by you now, for the transaction that locks the offered
                    amount on chain.
                  </Trans>
                ) : (
                  <Trans>
                    Paid by you when the offer is taken. Required if you are
                    only requesting assets.
                  </Trans>
                )
              }
            >
              <div className='max-w-xs'>
                <FeeAmountInput
                  id='fee'
                  allowAuto={false}
                  value={state.fee}
                  onValueChange={(values, sourceInfo) => {
                    // A prop change only echoes the stored fee. Writing it back
                    // would recreate the offer while Cancel is clearing it.
                    if (sourceInfo?.source === 'prop') return;
                    setState({ fee: values.value });
                  }}
                />
              </div>
            </OfferSettingCard>

            <OfferSettingCard
              title={<Trans>Expiration</Trans>}
              description={
                state.expiration !== null ? (
                  <Trans>
                    The offer closes automatically once the time runs out.
                  </Trans>
                ) : (
                  <Trans>
                    The offer stays open until it&apos;s taken or you cancel it.
                  </Trans>
                )
              }
              toggle={{
                checked: state.expiration !== null,
                onCheckedChange: (checked) => {
                  if (checked) {
                    setState({
                      expiration: {
                        days: expiry?.days?.toString() ?? '1',
                        hours: expiry?.hours?.toString() ?? '0',
                        minutes: expiry?.minutes?.toString() ?? '0',
                      },
                    });
                  } else {
                    setState({ expiration: null });
                  }
                },
              }}
            >
              {state.expiration !== null && (
                <div className='max-w-lg'>
                  <ExpirationInput
                    value={state.expiration}
                    onChange={(expiration) => setState({ expiration })}
                  />
                </div>
              )}
            </OfferSettingCard>

            <OfferSettingCard
              title={<Trans>Allow partial fills</Trans>}
              description={
                !canBePartial ? (
                  <Trans>
                    Available when you offer one token and request a different
                    one.
                  </Trans>
                ) : isPartial ? (
                  <Trans>
                    The offered amount is locked on chain when you create the
                    offer, and can be taken a part at a time at the same price.
                  </Trans>
                ) : (
                  <Trans>
                    Lets takers fill a part of the offer instead of all of it.
                  </Trans>
                )
              }
              toggle={{
                checked: isPartial,
                onCheckedChange: (checked) => setState({ partial: checked }),
                disabled: !canBePartial,
              }}
            >
              {isPartial && (
                <div className='grid max-w-lg grid-cols-1 gap-4 sm:grid-cols-2'>
                  <div className='flex flex-col gap-1.5'>
                    <Label htmlFor='partial-min-amount'>
                      <Trans>Smallest fill (optional)</Trans>
                    </Label>
                    <TokenAmountInput
                      id='partial-min-amount'
                      aria-label={t`Smallest fill`}
                      precision={state.requested.tokens[0].asset_id ? 3 : 12}
                      hideMaxButton
                      value={state.partialMinAmount ?? ''}
                      onValueChange={(values, sourceInfo) => {
                        if (sourceInfo?.source === 'prop') return;
                        setState({ partialMinAmount: values.value });
                      }}
                    />
                    <p className='text-xs text-muted-foreground'>
                      <Trans>
                        The least of the requested token a taker can pay at
                        once.
                      </Trans>
                    </p>
                  </div>
                  <div className='flex flex-col gap-1.5'>
                    <Label htmlFor='partial-required-fee'>
                      <Trans>Taker fee per fill (optional)</Trans>
                    </Label>
                    <TokenAmountInput
                      id='partial-required-fee'
                      aria-label={t`Taker fee per fill`}
                      precision={walletState.sync.unit.precision}
                      ticker={walletState.sync.unit.ticker}
                      hideMaxButton
                      value={state.partialRequiredFee ?? ''}
                      onValueChange={(values, sourceInfo) => {
                        if (sourceInfo?.source === 'prop') return;
                        setState({ partialRequiredFee: values.value });
                      }}
                    />
                    <p className='text-xs text-muted-foreground'>
                      <Trans>
                        The network fee each taker must pay, which keeps small
                        fills from being replaced for free.
                      </Trans>
                    </p>
                  </div>
                </div>
              )}
            </OfferSettingCard>

            {offeredNftCount > 1 && (
              <OfferSettingCard title={<Trans>NFT Offers</Trans>}>
                <OfferChoice
                  label={t`NFT offers`}
                  value={splitNftOffers ? 'split' : 'together'}
                  onValueChange={(value) =>
                    setState({ splitNftOffers: value === 'split' })
                  }
                  options={[
                    {
                      value: 'together',
                      label: <Trans>One offer</Trans>,
                      description: (
                        <Trans>All of the NFTs are taken together.</Trans>
                      ),
                    },
                    {
                      value: 'split',
                      label: <Trans>One offer per NFT</Trans>,
                      description: (
                        <Trans>
                          Each NFT gets its own offer, requesting the same
                          assets.
                        </Trans>
                      ),
                    },
                  ]}
                />
              </OfferSettingCard>
            )}

            <OfferSettingCard
              title={<Trans>Split coins first</Trans>}
              description={
                isPartial ? (
                  <Trans>
                    Not needed for a partial offer, which locks the exact amount
                    on chain.
                  </Trans>
                ) : isSplittingNftOffers ? (
                  <Trans>Not available when each NFT gets its own offer.</Trans>
                ) : isPreSplitting ? (
                  <Trans>
                    Keeps the rest of your balance spendable. The offer is
                    shared once the split is confirmed.
                  </Trans>
                ) : (
                  <Trans>
                    Without a split, the offer may lock up more of your balance
                    than it needs.
                  </Trans>
                )
              }
              toggle={{
                checked: isPreSplitting,
                onCheckedChange: (checked) => setState({ preSplit: checked }),
                disabled: isSplittingNftOffers || isPartial,
              }}
            >
              <div className='flex max-w-xs flex-col gap-1.5'>
                <Label htmlFor='pre-split-fee'>
                  <Trans>Split fee</Trans>
                </Label>
                <FeeAmountInput
                  id='pre-split-fee'
                  aria-label={t`Split fee`}
                  value={preSplitFee}
                  onValueChange={(values, sourceInfo) => {
                    if (sourceInfo?.source === 'prop') return;
                    setState({ preSplitFee: values.value });
                  }}
                />
              </div>
            </OfferSettingCard>
          </div>
        </div>

        <div className='mt-6 flex gap-2'>
          <Button
            variant='outline'
            onClick={() => {
              setState(null);
              navigate('/offers', { replace: true });
            }}
          >
            <Trans>Cancel</Trans>
          </Button>
          <ReadOnlyButton
            requiresSigning
            disabled={invalid}
            onClick={makeAction}
          >
            <Trans>Create Offer</Trans>
          </ReadOnlyButton>
        </div>

        <MakeOfferConfirmationDialog
          open={isConfirmDialogOpen}
          onOpenChange={setIsConfirmDialogOpen}
          onConfirm={handleConfirm}
          offerState={offerState}
          splitNftOffers={splitNftOffers}
          fee={state.fee || '0'}
          preSplitFee={isPreSplitting ? preSplitFee : null}
          // Marketplaces don't take partial offers yet.
          enabledMarketplaces={isPartial ? undefined : enabledMarketplaces}
          setEnabledMarketplaces={setEnabledMarketplaces}
        />

        <OfferCreationProgressDialog
          open={isProgressDialogOpen}
          onOpenChange={handleProgressDialogClose}
          offerState={offerState}
          splitNftOffers={splitNftOffers}
          preSplitFee={confirmedPreSplitFee}
          enabledMarketplaces={isPartial ? undefined : enabledMarketplaces}
          clearOfferState={() => {
            setState(null);
            navigate('/offers', { replace: true });
          }}
        />
      </Container>
    </>
  );
}
