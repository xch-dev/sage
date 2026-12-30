import { commands, OfferRecord, OfferSummary } from '@/bindings';
import { Assets, CatPresence } from '@/components/Assets';
import { MutableNftWarning } from '@/components/MutableNftWarning';
import { OfferPrice } from '@/components/OfferPrice';
import { summarySwap } from '@/lib/offerPrice';
import {
  TakeOfferAmounts,
  UnverifiedTradeWarning,
  unverifiedTrade,
  takeOfferAmounts,
} from '@/components/TakeOfferAmounts';
import { mutableOfferNftLabels } from '@/lib/nftUpdater';
import { Trans } from '@lingui/react/macro';
import { ArrowUpIcon, ArrowDownIcon, HandshakeIcon } from 'lucide-react';
import { useEffect, useState } from 'react';
import { ConfirmationAlert } from './ConfirmationAlert';
import { ConfirmationCard } from './ConfirmationCard';

interface TakeOfferConfirmationProps {
  offer: OfferSummary | OfferRecord;
}

export function TakeOfferConfirmation({ offer }: TakeOfferConfirmationProps) {
  const summary = 'summary' in offer ? offer.summary : offer;
  const amounts = takeOfferAmounts(summary);
  const [catPresence, setCatPresence] = useState<CatPresence>({});

  useEffect(() => {
    commands.getCats({}).then((data) => {
      const presence: CatPresence = {};
      data.cats.forEach((cat) => {
        presence[cat.asset_id ?? ''] = true;
      });
      setCatPresence(presence);
    });
  }, []);

  return (
    <div className='space-y-3 text-xs'>
      <ConfirmationAlert
        icon={HandshakeIcon}
        title={<Trans>Taking Offer</Trans>}
        variant='info'
      >
        <Trans>
          Taking this offer will send the assets you are paying to the
          recipient.
        </Trans>
      </ConfirmationAlert>

      <MutableNftWarning labels={mutableOfferNftLabels(summary)} />

      {summarySwap(summary) && (
        <ConfirmationCard>
          <div className='flex items-center justify-between gap-2'>
            <span className='font-medium'>
              <Trans>Price</Trans>
            </span>
            <OfferPrice summary={summary} flippable />
          </div>
        </ConfirmationCard>
      )}

      {unverifiedTrade(summary) ? (
        <UnverifiedTradeWarning />
      ) : amounts ? (
        <TakeOfferAmounts amounts={amounts} catPresence={catPresence} />
      ) : (
        <div className='grid grid-cols-1 gap-2'>
          <ConfirmationCard>
            <div className='flex items-center mb-2'>
              <ArrowUpIcon className='mr-2 h-3 w-3' />
              <span className='font-medium'>
                <Trans>Paying</Trans>
              </span>
            </div>
            <div className='text-[10px] text-muted-foreground mb-2'>
              <Trans>The assets you are paying.</Trans>
            </div>
            <Assets assets={summary.taker} catPresence={catPresence} />
          </ConfirmationCard>

          <ConfirmationCard>
            <div className='flex items-center mb-2'>
              <ArrowDownIcon className='mr-2 h-3 w-3' />
              <span className='font-medium'>
                <Trans>Receiving</Trans>
              </span>
            </div>
            <div className='text-[10px] text-muted-foreground mb-2'>
              <Trans>The assets you will receive.</Trans>
            </div>
            <Assets assets={summary.maker} catPresence={catPresence} />
          </ConfirmationCard>
        </div>
      )}
    </div>
  );
}
