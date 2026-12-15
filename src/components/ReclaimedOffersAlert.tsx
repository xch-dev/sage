import { TransactionInput } from '@/bindings';
import { Plural, Trans } from '@lingui/react/macro';
import { InfoIcon } from 'lucide-react';
import { Alert, AlertDescription, AlertTitle } from './ui/alert';

export interface ReclaimedOffersAlertProps {
  inputs: TransactionInput[];
  /** Offers the transaction is meant to end, such as when cancelling them. */
  cancelledOfferIds?: string[];
  className?: string;
}

function normalizeId(id: string): string {
  return id.toLowerCase().replace(/^0x/, '');
}

/** The partial offers whose funds the transaction reclaims, ending them. */
export function reclaimedOfferIds(
  inputs: TransactionInput[],
  cancelledOfferIds: string[] = [],
): string[] {
  const cancelled = new Set(cancelledOfferIds.map(normalizeId));
  const reclaimed = new Set<string>();

  for (const input of inputs) {
    if (!input.reclaimed_offer_id) continue;

    const id = normalizeId(input.reclaimed_offer_id);

    if (!cancelled.has(id)) reclaimed.add(id);
  }

  return [...reclaimed];
}

/**
 * Says that the transaction spends the funds of partial offers, which ends
 * them. The wallet does this with an expired offer's funds when its other coins
 * don't cover a transaction, so it can come as a surprise.
 */
export function ReclaimedOffersAlert({
  inputs,
  cancelledOfferIds,
  className,
}: ReclaimedOffersAlertProps) {
  const count = reclaimedOfferIds(inputs, cancelledOfferIds).length;

  if (count === 0) return null;

  return (
    <Alert className={className}>
      <InfoIcon className='h-4 w-4' aria-hidden='true' />
      <AlertTitle>
        <Trans>Reclaims Offer Funds</Trans>
      </AlertTitle>
      <AlertDescription>
        <Plural
          value={count}
          one='This also reclaims the funds of # expired partial offer, which ends that offer.'
          other='This also reclaims the funds of # expired partial offers, which ends those offers.'
        />
      </AlertDescription>
    </Alert>
  );
}
