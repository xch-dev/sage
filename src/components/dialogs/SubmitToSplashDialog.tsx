import { commands, OfferSummary } from '@/bindings';
import { describeAssets } from '@/components/OfferTileCard';
import { Alert, AlertDescription } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { LoadingButton } from '@/components/ui/loading-button';
import { useWallet } from '@/contexts/WalletContext';
import { useNetwork } from '@/hooks/useNetwork';
import { formatNumber } from '@/i18n';
import { toCustomError } from '@/lib/errors';
import { fetchOfferRecords } from '@/lib/offers';
import {
  hasUnknownTerms,
  partialFillPercent,
  remainingTrade,
} from '@/lib/partialOffers';
import { isUnencryptedRemote } from '@/lib/splash';
import { formatAddress, fromMojos } from '@/lib/utils';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Plural, Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { useEffect, useId, useRef, useState } from 'react';

interface SubmitToSplashDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  offerIds: string[];
  /** How many more offers were selected, but can't be submitted. */
  skippedCount?: number;
}

/** Asks before sending offers to the user's Splash node, and shows how it went. */
export function SubmitToSplashDialog({
  open,
  onOpenChange,
  offerIds,
  skippedCount = 0,
}: SubmitToSplashDialogProps) {
  // Mounted only while it's open, so that it starts over each time.
  return open ? (
    <OpenDialog
      onClose={() => onOpenChange(false)}
      offerIds={offerIds}
      skippedCount={skippedCount}
    />
  ) : null;
}

interface OpenDialogProps {
  onClose: () => void;
  offerIds: string[];
  skippedCount: number;
}

interface RefusedOffer {
  offerId: string;
  reason: string;
}

function isSameList(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((id, index) => id === b[index]);
}

/** What sets a partial offer apart from one that's taken whole. */
function PartialTerms({ taker, partial }: OfferSummary) {
  const { unit } = useWalletState().sync;

  if (!partial) return null;

  const percent = partialFillPercent(partial);
  const smallestFill = describeAssets(
    taker.map((asset) => ({
      ...asset,
      amount: partial.min_requested_amount ?? 0,
    })),
  );
  const requiredFee = BigNumber(partial.required_fee ?? 0);
  const fee = `${formatNumber({
    value: fromMojos(requiredFee, unit.precision),
    maximumFractionDigits: unit.precision,
  })} ${unit.ticker}`;

  return (
    <span className='block text-muted-foreground'>
      {BigNumber(partial.filled_offered_amount).gt(0) ? (
        <Trans>
          Partial offer, showing what&apos;s left ({percent}% filled).
        </Trans>
      ) : (
        <Trans>Partial offer.</Trans>
      )}{' '}
      <Trans>Smallest fill: {smallestFill}.</Trans>
      {requiredFee.gt(0) && (
        <>
          {' '}
          <Trans>Required fee per fill: {fee}.</Trans>
        </>
      )}
    </span>
  );
}

function OpenDialog({
  onClose,
  offerIds: currentOfferIds,
  skippedCount,
}: OpenDialogProps) {
  const { isTransactionDisabled } = useWallet();
  const { network, isTestnet } = useNetwork();
  const isUnsupported = network === 'unknown';
  const warningId = useId();

  const [nodeUrl, setNodeUrl] = useState<string | null>(null);
  const [offerIds, setOfferIds] = useState(currentOfferIds);
  /** What each offer trades, by its id, for those that could be loaded. */
  const [labels, setLabels] = useState<Record<string, string>>({});
  /** The same offers' summaries, for those that are partial. */
  const [partials, setPartials] = useState<Record<string, OfferSummary>>({});
  const [loadState, setLoadState] = useState<'loading' | 'retrying' | 'done'>(
    'loading',
  );
  /** Why some couldn't be loaded, unless they aren't in the wallet anymore. */
  const [loadError, setLoadError] = useState<string | null>(null);
  const [hasStarted, setHasStarted] = useState(false);
  const [submitted, setSubmitted] = useState<string[]>([]);
  // Submitting these again wouldn't help, unlike after a problem with the node.
  const [refused, setRefused] = useState<RefusedOffer[]>([]);
  const [nodeError, setNodeError] = useState<string | null>(null);
  /** The offer that was being submitted when the node had a problem. */
  const [failedOfferId, setFailedOfferId] = useState<string | null>(null);
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [isStopping, setIsStopping] = useState(false);

  // Unlike state, these are already set for a second click in the same render.
  const isBusy = useRef(false);
  const isStopped = useRef(false);

  // Once some have been sent, it keeps to the offers that were confirmed.
  if (!hasStarted && !isSameList(offerIds, currentOfferIds)) {
    setOfferIds(currentOfferIds);
    setLoadState('loading');
  }

  // Nothing is sent until it says what all of the offers trade.
  const isPreviewComplete =
    loadState === 'done' && offerIds.every((id) => id in labels);

  const remaining = offerIds.filter(
    (id) =>
      !submitted.includes(id) && !refused.some(({ offerId }) => offerId === id),
  );
  const total = offerIds.length;
  const isMultiple = total > 1;
  const submittedCount = submitted.length;
  const remainingCount = remaining.length;
  const isFinished = remainingCount === 0;
  const hasPartial = offerIds.some((id) => id in partials);
  // It's worked out from the address that the offers are sent to.
  const isUnencrypted = nodeUrl !== null && isUnencryptedRemote(nodeUrl);

  useEffect(() => {
    commands
      .networkConfig()
      .then((config) => setNodeUrl(config.splash_node_url))
      .catch((error) => setNodeError(toCustomError(error).reason));

    return () => {
      isStopped.current = true;
    };
  }, []);

  useEffect(() => {
    let isCurrent = true;
    let reason: string | null = null;

    fetchOfferRecords(offerIds, (error) => {
      reason = toCustomError(error).reason;
    }).then((records) => {
      if (!isCurrent) return;

      const trades = records.map(({ offer_id, summary }) => {
        const { maker, taker } = remainingTrade(summary);
        const offered = describeAssets(maker);
        const requested = describeAssets(taker, hasUnknownTerms(summary));
        return { id: offer_id, trade: t`${offered} for ${requested}` };
      });
      const counts = new Map<string, number>();
      for (const { trade } of trades) {
        counts.set(trade, (counts.get(trade) ?? 0) + 1);
      }

      // Offers can trade the same things, but each has its own result.
      setLabels(
        Object.fromEntries(
          trades.map(({ id, trade }) => [
            id,
            counts.get(trade) === 1 ? trade : `${trade} (${formatAddress(id)})`,
          ]),
        ),
      );
      setPartials(
        Object.fromEntries(
          records
            .filter(({ summary }) => summary.partial)
            .map(({ offer_id, summary }) => [offer_id, summary]),
        ),
      );
      setLoadError(reason);
      setLoadState('done');
    });

    return () => {
      isCurrent = false;
    };
  }, [offerIds]);

  const submit = async () => {
    if (isBusy.current || nodeUrl === null || !isPreviewComplete) return;

    isBusy.current = true;
    isStopped.current = false;
    setHasStarted(true);
    setIsSubmitting(true);
    setNodeError(null);
    setFailedOfferId(null);

    for (const offerId of remaining) {
      if (isStopped.current) break;

      try {
        await commands.submitOfferToSplash({
          offer_id: offerId,
          node_url: nodeUrl,
        });
        setSubmitted((ids) => [...ids, offerId]);
      } catch (error) {
        const { kind, reason } = toCustomError(error);

        // The node isn't working, so it won't take the rest either.
        if (kind === 'internal') {
          setNodeError(reason);
          setFailedOfferId(offerId);
          break;
        }

        setRefused((refused) => [...refused, { offerId, reason }]);
      }
    }

    setIsSubmitting(false);
    setIsStopping(false);
    isBusy.current = false;
  };

  const offerLabel = (offerId: string) =>
    labels[offerId] ?? formatAddress(offerId);

  const offerResult = (offerId: string) => {
    if (submitted.includes(offerId)) return <Trans>Submitted</Trans>;
    if (!remaining.includes(offerId)) return <Trans>Not submitted</Trans>;
    return null;
  };

  const title = () => {
    if (isFinished) {
      if (submittedCount === total) return <Trans>Submitted to Splash</Trans>;
      if (submittedCount === 0) return <Trans>Not submitted to Splash</Trans>;
      return <Trans>Some offers weren&apos;t submitted</Trans>;
    }
    if (!isMultiple) return <Trans>Submit offer to Splash?</Trans>;
    if (remainingCount < total) {
      return <Trans>Submit the remaining offers to Splash?</Trans>;
    }
    return <Trans>Submit {total} offers to Splash?</Trans>;
  };

  const description = () => {
    if (isFinished && submittedCount === 0) {
      return <Trans>The reason is shown below.</Trans>;
    }
    if (isFinished) {
      return isMultiple ? (
        <Trans>
          Your Splash node accepted{' '}
          <Plural value={submittedCount} one='# offer' other='# offers' />, to
          broadcast to the peers it&apos;s connected to.
        </Trans>
      ) : (
        <Trans>
          Your Splash node accepted the offer, and will broadcast it to the
          peers it&apos;s connected to.
        </Trans>
      );
    }
    return (
      <>
        {isMultiple ? (
          <Trans>
            This makes the offers public. The Splash node below will broadcast
            them to everyone on the Splash network, where anyone can take them.
          </Trans>
        ) : (
          <Trans>
            This makes the offer public. The Splash node below will broadcast it
            to everyone on the Splash network, where anyone can take it.
          </Trans>
        )}{' '}
        {isTransactionDisabled ? (
          <Trans>
            This can&apos;t be undone, and this wallet can&apos;t cancel offers.
          </Trans>
        ) : isMultiple ? (
          <Trans>
            This can&apos;t be undone, but you can cancel the offers on-chain.
          </Trans>
        ) : (
          <Trans>
            This can&apos;t be undone, but you can cancel the offer on-chain.
          </Trans>
        )}
      </>
    );
  };

  return (
    <Dialog open onOpenChange={(open) => !open && !isSubmitting && onClose()}>
      <DialogContent closeDisabled={isSubmitting}>
        <DialogHeader>
          <DialogTitle>{title()}</DialogTitle>
          <DialogDescription>{description()}</DialogDescription>
        </DialogHeader>

        <div className='min-w-0 space-y-3 text-sm'>
          <div className='space-y-2 rounded-md border p-3'>
            <div>
              <div className='text-muted-foreground'>
                {isMultiple ? <Trans>Offers</Trans> : <Trans>Offer</Trans>}
              </div>
              <ul className='max-h-32 space-y-1 overflow-y-auto wrap-anywhere'>
                {offerIds.map((offerId) => (
                  <li key={offerId} className='flex justify-between gap-3'>
                    <span>
                      {offerLabel(offerId)}
                      {offerId in partials && (
                        <PartialTerms {...partials[offerId]} />
                      )}
                    </span>
                    {isMultiple && (
                      <span className='shrink-0 text-muted-foreground'>
                        {offerResult(offerId)}
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
            <div>
              <div className='text-muted-foreground'>
                <Trans>Splash node</Trans>
              </div>
              <div className='break-all font-mono'>{nodeUrl ?? '…'}</div>
            </div>
          </div>

          {!isFinished && isUnencrypted && (
            <Alert id={warningId} role='note' variant='warning'>
              <AlertDescription>
                <Trans>
                  The connection to this node isn&apos;t encrypted. Others on
                  the network could read or change what&apos;s sent.
                </Trans>
              </AlertDescription>
            </Alert>
          )}

          {skippedCount > 0 && (
            <p>
              <Plural
                value={skippedCount}
                one='# selected offer was left out. Only active offers that request something can be submitted, once their terms are known.'
                other='# selected offers were left out. Only active offers that request something can be submitted, once their terms are known.'
              />
            </p>
          )}

          {!isFinished && hasPartial && (
            <p className='text-muted-foreground'>
              <Trans>
                A partial offer can be taken a part at a time, and needs Splash
                0.3.0 or newer.
              </Trans>
              {!isTransactionDisabled && (
                <>
                  {' '}
                  <Trans>
                    Cancelling it returns only what hasn&apos;t been taken.
                  </Trans>
                </>
              )}
            </p>
          )}

          {!isFinished && (
            <p className='text-muted-foreground'>
              <Trans>
                You need to run a Splash node yourself. You can find out how, or
                change its address, in Settings, under Network &amp; Sync.
              </Trans>
              {isTestnet && (
                <>
                  {' '}
                  <Trans>
                    You&apos;re on a testnet, so the node must have been started
                    with --testnet.
                  </Trans>
                </>
              )}
            </p>
          )}

          <div role='status'>
            {isMultiple && (isSubmitting || remainingCount < total) && (
              <p>
                <Trans>
                  {submittedCount} of {total} offers submitted
                </Trans>
              </p>
            )}
          </div>

          {isUnsupported && (
            <Alert variant='destructive'>
              <AlertDescription>
                <Trans>
                  Splash only has a mainnet and a testnet network, so offers on
                  this network can&apos;t be submitted.
                </Trans>
              </AlertDescription>
            </Alert>
          )}

          {!isPreviewComplete && loadState !== 'loading' && (
            <Alert variant='destructive'>
              <AlertDescription className='space-y-2 wrap-anywhere'>
                {loadError === null ? (
                  <p>
                    {isMultiple ? (
                      <Trans>
                        Some of the offers aren&apos;t in this wallet anymore,
                        so none were submitted. Close this and select the others
                        again.
                      </Trans>
                    ) : (
                      <Trans>
                        The offer isn&apos;t in this wallet anymore, so it
                        can&apos;t be submitted.
                      </Trans>
                    )}
                  </p>
                ) : (
                  <>
                    <p>
                      {isMultiple ? (
                        <Trans>
                          Some of the offers couldn&apos;t be loaded, so none
                          can be submitted yet.
                        </Trans>
                      ) : (
                        <Trans>
                          The offer couldn&apos;t be loaded, so it can&apos;t be
                          submitted yet.
                        </Trans>
                      )}
                    </p>
                    <p>{loadError}</p>
                    {/* It isn't in place of the submit button, so that clicking
                        it twice can't submit offers that were only just shown. */}
                    <LoadingButton
                      variant='outline'
                      size='sm'
                      loading={loadState === 'retrying'}
                      loadingText={t`Loading...`}
                      onClick={() => {
                        setLoadState('retrying');
                        // A new list loads them again, even if it's the same ones.
                        setOfferIds([...offerIds]);
                      }}
                    >
                      <Trans>Try Again</Trans>
                    </LoadingButton>
                  </>
                )}
              </AlertDescription>
            </Alert>
          )}

          {(nodeError !== null || refused.length > 0) && (
            <Alert variant='destructive'>
              <AlertDescription className='max-h-40 space-y-2 overflow-y-auto wrap-anywhere'>
                {nodeError !== null && (
                  <div>
                    {isMultiple && failedOfferId !== null && (
                      <p className='font-medium'>{offerLabel(failedOfferId)}</p>
                    )}
                    <p>{nodeError}</p>
                  </div>
                )}
                {refused.map(({ offerId, reason }) => (
                  <div key={offerId}>
                    {isMultiple && (
                      <p className='font-medium'>{offerLabel(offerId)}</p>
                    )}
                    <p>{reason}</p>
                  </div>
                ))}
              </AlertDescription>
            </Alert>
          )}
        </div>

        <DialogFooter>
          {isFinished ? (
            <Button onClick={onClose}>
              {submittedCount > 0 ? <Trans>Done</Trans> : <Trans>Close</Trans>}
            </Button>
          ) : (
            <>
              {isSubmitting && isMultiple ? (
                <Button
                  variant='outline'
                  disabled={isStopping}
                  onClick={() => {
                    isStopped.current = true;
                    setIsStopping(true);
                  }}
                >
                  {isStopping ? (
                    <Trans>Stopping...</Trans>
                  ) : (
                    <Trans>Stop</Trans>
                  )}
                </Button>
              ) : (
                <Button
                  variant='outline'
                  onClick={onClose}
                  disabled={isSubmitting}
                >
                  {nodeError !== null || remainingCount < total ? (
                    <Trans>Close</Trans>
                  ) : (
                    <Trans>Cancel</Trans>
                  )}
                </Button>
              )}
              <LoadingButton
                onClick={submit}
                loading={isSubmitting}
                loadingText={t`Submitting...`}
                aria-describedby={isUnencrypted ? warningId : undefined}
                disabled={
                  isUnsupported || nodeUrl === null || !isPreviewComplete
                }
              >
                {isUnencrypted ? (
                  <Trans>Submit Unencrypted</Trans>
                ) : nodeError !== null && nodeUrl !== null ? (
                  <Trans>Try Again</Trans>
                ) : (
                  <Trans>Submit to Splash</Trans>
                )}
              </LoadingButton>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
