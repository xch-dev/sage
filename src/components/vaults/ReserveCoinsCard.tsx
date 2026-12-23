import { VaultOfferMode } from '@/bindings';
import { OfferSettingCard } from '@/components/OfferSettings';
import { Label } from '@/components/ui/label';
import { FeeAmountInput } from '@/components/ui/masked-input';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { ReactNode } from 'react';

interface ReserveCoinsCardProps {
  offerMode: VaultOfferMode | null;
  isReserving: boolean;
  onReservingChange: (isReserving: boolean) => void;
  /** Whether the coins are locked on chain in another way, or there are several offers. */
  isUnavailable: ReactNode | null;
  fee: string;
  onFeeChange: (fee: string) => void;
}

/** Whether a vault first moves what it offers into coins that are only for the offer. That decides
 *  what ends the offer, so it takes the place of splitting coins. */
export function ReserveCoinsCard({
  offerMode,
  isReserving,
  onReservingChange,
  isUnavailable,
  fee,
  onFeeChange,
}: ReserveCoinsCardProps) {
  let description: ReactNode;

  if (isUnavailable) {
    description = isUnavailable;
  } else if (offerMode === 'not_used_yet') {
    description = (
      <Trans>
        This vault hasn&apos;t been used since its keys were set, so it has to
        do this for now. Once it has sent something, offers are ready right
        away.
      </Trans>
    );
  } else if (isReserving) {
    description = (
      <Trans>
        Takes about a minute and a small fee, and the rest of your balance stays
        free. The offer can still be taken after the vault&apos;s keys change,
        until you cancel it.
      </Trans>
    );
  } else if (offerMode === 'coin_signed') {
    description = (
      <Trans>
        Because of the kind of key this vault has, using it for anything else
        cancels the offer.
      </Trans>
    );
  } else {
    description = (
      <Trans>
        The offer is ready right away, and may hold more of your balance than it
        needs. Sending or making other offers won&apos;t cancel it. Changing the
        vault&apos;s keys ends it, and a recovery pauses it.
      </Trans>
    );
  }

  return (
    <OfferSettingCard
      title={<Trans>Reserve exact coins first</Trans>}
      description={description}
      toggle={{
        checked: isReserving,
        onCheckedChange: onReservingChange,
        disabled: isUnavailable !== null || offerMode === 'not_used_yet',
      }}
    >
      <div className='flex max-w-xs flex-col gap-1.5'>
        <Label htmlFor='reserve-fee'>
          <Trans>Fee to reserve them</Trans>
        </Label>
        <FeeAmountInput
          id='reserve-fee'
          aria-label={t`Fee to reserve them`}
          value={fee}
          onValueChange={(values, sourceInfo) => {
            if (sourceInfo?.source === 'prop') return;
            onFeeChange(values.value);
          }}
        />
      </div>
    </OfferSettingCard>
  );
}
