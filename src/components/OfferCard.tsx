import { commands, OfferRecordStatus, OfferSummary } from '@/bindings';
import { Assets } from '@/components/Assets';
import { SubmitToSplashDialog } from '@/components/dialogs/SubmitToSplashDialog';
import { MarketplaceCard } from '@/components/MarketplaceCard';
import { MutableNftWarning } from '@/components/MutableNftWarning';
import { NumberFormat } from '@/components/NumberFormat';
import { OfferPrice } from '@/components/OfferPrice';
import {
  TakeOfferAmounts,
  UnverifiedTradeWarning,
  unverifiedTrade,
  takeOfferAmounts,
} from '@/components/TakeOfferAmounts';
import { offerStatusLabel } from '@/components/OfferStatusBadge';
import { summarySwap } from '@/lib/offerPrice';
import { marketplaces } from '@/lib/marketplaces';
import { mutableOfferNftLabels } from '@/lib/nftUpdater';
import { canSubmitToSplash } from '@/lib/splash';
import { cn, formatTimestamp, fromMojos } from '@/lib/utils';
import { useNetwork } from '@/hooks/useNetwork';
import { useWalletState } from '@/state';
import { shareText } from '@buildyourwebapp/tauri-plugin-sharesheet';
import { hasUnknownTerms } from '@/lib/partialOffers';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { platform } from '@tauri-apps/plugin-os';
import {
  Calendar,
  Clock,
  Copy,
  HandCoinsIcon,
  InfoIcon,
  RadioTower,
  Share,
  ShoppingBasketIcon,
  Tags,
} from 'lucide-react';
import { useEffect, useState } from 'react';
import { toast } from 'react-toastify';
import { LabeledItem } from './LabeledItem';
import { PartialOfferDetails } from './PartialOfferDetails';
import { PartialOfferBadge } from './PartialOfferProgress';
import { Button } from './ui/button';
import { Card, CardContent, CardHeader, CardTitle } from './ui/card';

// Interface to track CAT presence in wallet
type CatPresence = Record<string, boolean>;

interface OfferCardProps {
  offerId?: string;
  offer?: string;
  status?: OfferRecordStatus;
  creationTimestamp?: number;
  summary?: OfferSummary;
  content?: React.ReactNode;
  /** Tighter padding and no section descriptions, for dialogs. */
  compact?: boolean;
  /** Show the taker's balance changes on the offer review and approval screens. */
  taking?: boolean;
}

export function OfferCard({
  offerId,
  offer,
  status,
  creationTimestamp,
  summary: offerSummary,
  content,
  compact = false,
  taking = false,
}: OfferCardProps) {
  const walletState = useWalletState();
  const { isTestnet } = useNetwork();
  // State to track which CATs are present in the wallet
  const [catPresence, setCatPresence] = useState<CatPresence>({});
  const [isSplashOpen, setIsSplashOpen] = useState(false);
  const isMobile = platform() === 'ios' || platform() === 'android';

  const handleShare = async () => {
    if (!offer) return;

    try {
      await shareText(offer, {
        title: t`Offer`,
        mimeType: 'text/plain',
      });
    } catch (error: unknown) {
      toast.error(`${error instanceof Error ? error.message : String(error)}`);
    }
  };

  const handleCopy = async () => {
    if (!offer) return;

    try {
      await navigator.clipboard.writeText(offer);
      toast.success(t`Offer copied to clipboard`);
    } catch (error: unknown) {
      toast.error(`${error instanceof Error ? error.message : String(error)}`);
    }
  };

  useEffect(() => {
    commands.getCats({}).then((data) => {
      const presence: CatPresence = {};
      data.cats.forEach((cat) => {
        presence[cat.asset_id ?? ''] = true;
      });
      setCatPresence(presence);
    });
  }, []);

  if (!offerSummary) return null;

  const amounts = taking ? takeOfferAmounts(offerSummary) : null;
  const headerClass = cn('pb-2', compact && 'p-4 pb-2');
  const contentClass = compact ? 'p-4 pt-0' : undefined;
  const titleClass = cn(
    'font-medium flex items-center',
    compact ? 'text-base' : 'text-lg',
  );

  return (
    <div
      className={cn(
        '@container flex flex-col max-w-(--breakpoint-lg) pr-1',
        compact ? 'gap-3' : 'gap-4',
      )}
    >
      <Card>
        <CardHeader className={headerClass}>
          <CardTitle
            className={cn(
              'flex items-center justify-between',
              compact && 'text-base',
            )}
          >
            <div className='flex items-center gap-2'>
              <InfoIcon className='h-5 w-5' aria-hidden='true' />
              <Trans>Offer Details</Trans>
            </div>
            {offer && (
              <div className='flex items-center gap-2'>
                {!isMobile && (
                  <button
                    type='button'
                    onClick={handleCopy}
                    className='flex items-center gap-2 px-3 py-1.5 rounded-md border hover:bg-accent w-fit'
                    title={t`Copy offer`}
                  >
                    <Copy className='h-4 w-4' aria-hidden='true' />
                  </button>
                )}
                {isMobile && (
                  <button
                    type='button'
                    onClick={handleShare}
                    className='flex items-center gap-2 px-3 py-1.5 rounded-md border hover:bg-accent w-fit'
                    title={t`Share offer`}
                  >
                    <Share className='h-4 w-4' aria-hidden='true' />
                  </button>
                )}
              </div>
            )}
          </CardTitle>
        </CardHeader>
        <CardContent className={contentClass}>
          {(status || offerSummary.partial) && (
            <div className='flex items-center gap-4 mb-4'>
              {status && (
                <div
                  className={`px-3 py-1 rounded-full text-sm font-medium ${
                    status === 'active' || status === 'pending'
                      ? 'bg-yellow-100 text-yellow-800 dark:bg-yellow-900 dark:text-yellow-300'
                      : status === 'completed'
                        ? 'bg-blue-100 text-blue-800 dark:bg-blue-900 dark:text-blue-300'
                        : status === 'cancelled'
                          ? 'bg-amber-100 text-amber-800 dark:bg-amber-900 dark:text-amber-300'
                          : 'bg-red-100 text-red-800 dark:bg-red-900 dark:text-red-300'
                  }`}
                >
                  {offerStatusLabel(status)}
                </div>
              )}
              {offerSummary.partial && (
                <PartialOfferBadge partial={offerSummary.partial} />
              )}
            </div>
          )}

          <div className='grid grid-cols-[repeat(auto-fit,minmax(8rem,1fr))] gap-4 *:min-w-0'>
            {creationTimestamp && (
              <div className='flex items-start gap-2'>
                <Calendar
                  className='h-4 w-4 mt-0.5 shrink-0 text-muted-foreground'
                  aria-hidden='true'
                />
                <LabeledItem
                  label={t`Created`}
                  content={formatTimestamp(creationTimestamp, 'short', 'short')}
                />
              </div>
            )}

            {(offerSummary.expiration_timestamp ||
              offerSummary.expiration_height) && (
              <div className='flex items-start gap-2'>
                <Clock
                  className='h-4 w-4 mt-0.5 shrink-0 text-muted-foreground'
                  aria-hidden='true'
                />
                <LabeledItem
                  label={t`Expires`}
                  content={
                    offerSummary.expiration_timestamp
                      ? formatTimestamp(
                          offerSummary.expiration_timestamp,
                          'short',
                          'short',
                        )
                      : offerSummary.expiration_height
                        ? offerSummary.expiration_height?.toString()
                        : null
                  }
                />
              </div>
            )}

            {summarySwap(offerSummary) && (
              <LabeledItem label={t`Price`} content={null}>
                <div className='text-sm'>
                  <OfferPrice summary={offerSummary} flippable />
                </div>
              </LabeledItem>
            )}

            {/* A partial offer's fees are paid by whoever fills it. */}
            {!offerSummary.partial && (
              <LabeledItem label={t`Maker Fee`} content={null}>
                <div className='text-sm'>
                  <NumberFormat
                    value={fromMojos(
                      offerSummary.fee,
                      walletState.sync.unit.precision,
                    )}
                    minimumFractionDigits={0}
                    maximumFractionDigits={walletState.sync.unit.precision}
                  />{' '}
                  {walletState.sync.unit.ticker}
                </div>
              </LabeledItem>
            )}
          </div>
        </CardContent>
      </Card>

      {offerSummary.partial && (
        <PartialOfferDetails
          summary={offerSummary}
          partial={offerSummary.partial}
        />
      )}

      <MutableNftWarning labels={mutableOfferNftLabels(offerSummary)} />

      {taking && unverifiedTrade(offerSummary) ? (
        <UnverifiedTradeWarning />
      ) : amounts ? (
        <>
          <TakeOfferAmounts amounts={amounts} catPresence={catPresence} />
          {content}
        </>
      ) : (
        <div
          className={cn(
            'grid grid-cols-1 @xl:grid-cols-2',
            compact ? 'gap-3' : 'gap-4',
          )}
        >
          <Card>
            <CardHeader className={headerClass}>
              <CardTitle className={titleClass}>
                <ShoppingBasketIcon
                  className='mr-2 h-5 w-5'
                  aria-hidden='true'
                />
                <Trans>Requested</Trans>
              </CardTitle>
              {!compact && (
                <p className='text-sm text-muted-foreground'>
                  <Trans>
                    The assets the taker will have to pay to fulfill the offer.
                  </Trans>
                </p>
              )}
            </CardHeader>
            <CardContent className={cn('flex flex-col gap-3', contentClass)}>
              <Assets
                assets={offerSummary.taker}
                catPresence={catPresence}
                unknownAmounts={hasUnknownTerms(offerSummary)}
              />
              {content}
            </CardContent>
          </Card>

          <Card>
            <CardHeader className={headerClass}>
              <CardTitle className={titleClass}>
                <HandCoinsIcon className='mr-2 h-5 w-5' aria-hidden='true' />
                <Trans>Offered</Trans>
              </CardTitle>
              {!compact && (
                <p className='text-sm text-muted-foreground'>
                  <Trans>
                    The assets being given to the taker in the offer.
                  </Trans>
                </p>
              )}
            </CardHeader>
            <CardContent className={cn('flex flex-col gap-3', contentClass)}>
              <Assets assets={offerSummary.maker} catPresence={catPresence} />
            </CardContent>
          </Card>
        </div>
      )}

      {offerId && !offerSummary.partial && (
        <Card>
          <CardHeader className={headerClass}>
            <CardTitle className={titleClass}>
              <Tags className='mr-2 h-5 w-5' aria-hidden='true' />
              <Trans>Marketplaces</Trans>
            </CardTitle>
            <p className='text-sm text-muted-foreground'>
              <Trans>Share your offer on these marketplaces.</Trans>
            </p>
          </CardHeader>
          <CardContent className={cn('flex flex-col gap-3', contentClass)}>
            {status === 'pending' ? (
              <p className='text-sm text-muted-foreground'>
                <Trans>
                  The coins for this offer are still being split, so
                  marketplaces won&apos;t accept it yet. If you chose to upload
                  it when you made it, that will happen once the split is
                  confirmed.
                </Trans>
              </p>
            ) : (
              <div className='flex flex-col md:flex-row items-start gap-8'>
                {marketplaces.map((marketplace) => (
                  <MarketplaceCard
                    key={marketplace.id}
                    offer={offer || ''}
                    offerId={offerId}
                    offerSummary={offerSummary}
                    isTestnet={isTestnet}
                    marketplace={marketplace}
                  />
                ))}
              </div>
            )}
          </CardContent>
        </Card>
      )}

      {offerId &&
        status &&
        canSubmitToSplash({ status, summary: offerSummary }) && (
          <Card>
            <CardHeader className={headerClass}>
              <CardTitle className={titleClass}>
                <RadioTower className='mr-2 h-5 w-5' aria-hidden='true' />
                <Trans>Splash</Trans>
              </CardTitle>
              <p className='text-sm text-muted-foreground'>
                <Trans>
                  Share your offer with everyone on the Splash peer-to-peer
                  network, using a Splash node you run.
                </Trans>
              </p>
            </CardHeader>
            <CardContent className={contentClass}>
              <Button variant='outline' onClick={() => setIsSplashOpen(true)}>
                <Trans>Submit to Splash</Trans>
              </Button>
            </CardContent>
          </Card>
        )}

      {/* It stays open if the offer is taken meanwhile, which hides the card. */}
      {offerId && (
        <SubmitToSplashDialog
          open={isSplashOpen}
          onOpenChange={setIsSplashOpen}
          offerIds={[offerId]}
        />
      )}
    </div>
  );
}
