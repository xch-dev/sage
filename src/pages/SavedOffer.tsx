import { commands, events, OfferRecord } from '@/bindings';
import Container from '@/components/Container';
import { CancelOffersFlow } from '@/components/dialogs/CancelOffersFlow';
import Header from '@/components/Header';
import { OfferCard } from '@/components/OfferCard';
import { partialCancelText } from '@/components/PartialOfferProgress';
import { ReadOnlyButton } from '@/components/ReadOnlyButton';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { canCancelOffer, isPartialOffer } from '@/lib/partialOffers';
import { Trans } from '@lingui/react/macro';
import { useEffect, useState } from 'react';
import { useParams } from 'react-router-dom';

export function SavedOffer() {
  const { offer_id: offerId } = useParams();
  const { addError } = useErrors();

  const { isTransactionDisabled } = useWallet();

  const [record, setRecord] = useState<OfferRecord | null>(null);
  const [isCancelOpen, setIsCancelOpen] = useState(false);

  // An expired partial offer can't be taken. What wasn't taken becomes spendable
  // after a grace period, and can be reclaimed on its own at any time.
  const isReclaim = record?.status === 'expired';

  useEffect(() => {
    if (!offerId) return;

    const refresh = () => {
      commands
        .getOffer({ offer_id: offerId })
        .then((data) => setRecord(data.offer))
        .catch(addError);
    };

    refresh();

    // The offer's status changes as its coins are split, taken, or cancelled.
    const unlisten = events.syncEvent.listen((event) => {
      if (event.payload.type === 'coin_state') {
        refresh();
      }
    });

    return () => {
      unlisten.then((u) => u());
    };
  }, [offerId, addError]);

  return (
    <>
      <Header title='Saved Offer' />

      <Container>
        {record && (
          <OfferCard
            offerId={record.offer_id}
            offer={record.offer}
            status={record.status}
            summary={record.summary}
            creationTimestamp={record.creation_timestamp}
          />
        )}

        {record && isPartialOffer(record) && (
          <div className='mt-4'>
            <ReadOnlyButton
              variant='outline'
              disabled={!canCancelOffer(record) || isTransactionDisabled}
              onClick={() => setIsCancelOpen(true)}
            >
              {isReclaim ? (
                <Trans>Reclaim Funds</Trans>
              ) : (
                <Trans>Cancel Offer</Trans>
              )}
            </ReadOnlyButton>

            <CancelOffersFlow
              open={isCancelOpen}
              onOpenChange={setIsCancelOpen}
              offers={[record]}
              onConfirm={() => undefined}
              {...partialCancelText(isReclaim)}
            />
          </div>
        )}
      </Container>
    </>
  );
}
