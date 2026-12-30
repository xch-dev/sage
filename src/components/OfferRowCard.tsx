import { OfferRecord } from '@/bindings';
import { CancelOffersFlow } from '@/components/dialogs/CancelOffersFlow';
import { DeleteOfferDialog } from '@/components/dialogs/DeleteOfferDialog';
import { OfferSummaryCard } from '@/components/OfferSummaryCard';
import { partialCancelText } from '@/components/PartialOfferProgress';
import { OfferTileCard, offerSummaryLabel } from '@/components/OfferTileCard';
import { SelectableCard, SelectionState } from '@/components/SelectableCard';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { CardSize } from '@/hooks/useNftParams';
import { buildTakeOfferLink } from '@/lib/deepLink';
import { deleteOffers } from '@/lib/offers';
import {
  canCancelOffer,
  canDeleteOffer,
  isPartialOffer,
} from '@/lib/partialOffers';
import { canSubmitToSplash } from '@/lib/splash';
import { Trans } from '@lingui/react/macro';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import {
  CircleOff,
  CopyIcon,
  MoreVertical,
  RadioTower,
  Tags,
  TrashIcon,
  Link2,
} from 'lucide-react';
import { useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';

interface OfferRowCardProps {
  record: OfferRecord;
  refresh: () => void;
  /** Asks before submitting it. The list does, since this row can go away. */
  onSubmitToSplash: () => void;
  selectionState?: SelectionState;
  size?: CardSize;
}

export function OfferRowCard({
  record,
  refresh,
  onSubmitToSplash,
  selectionState = null,
  size = CardSize.Large,
}: OfferRowCardProps) {
  const navigate = useNavigate();
  const { isTransactionDisabled } = useWallet();
  const { addError } = useErrors();
  const [isDeleteOpen, setIsDeleteOpen] = useState(false);
  // Null when a link can't carry the offer, so the menu item is disabled
  const offerLink = useMemo(
    () => buildTakeOfferLink(record.offer),
    [record.offer],
  );
  const [isCancelOpen, setIsCancelOpen] = useState(false);
  // An expired partial offer can't be taken, but still holds what wasn't.
  const isReclaim = isPartialOffer(record) && record.status === 'expired';

  const actions = (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant='ghost'
          size='icon'
          className='-mr-1.5 shrink-0'
          onClick={(e) => e.stopPropagation()}
        >
          <MoreVertical className='h-5 w-5' aria-hidden='true' />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align='end'>
        <DropdownMenuGroup>
          <DropdownMenuItem
            className='cursor-pointer'
            onClick={(e) => {
              e.stopPropagation();
              writeText(record.offer);
            }}
            // The offer string isn't known for a partial offer found on chain.
            disabled={!record.offer}
          >
            <CopyIcon className='mr-2 h-4 w-4' aria-hidden='true' />
            <span>
              <Trans>Copy</Trans>
            </span>
          </DropdownMenuItem>

          <DropdownMenuItem
            className='cursor-pointer'
            onClick={(e) => {
              e.stopPropagation();
              if (offerLink) writeText(offerLink);
            }}
            disabled={!offerLink}
          >
            <Link2 className='mr-2 h-4 w-4' aria-hidden='true' />
            <span>
              <Trans>Copy Sage link</Trans>
              {record.offer && !offerLink && (
                <span className='block text-xs text-muted-foreground'>
                  <Trans>Too large for a link</Trans>
                </span>
              )}
            </span>
          </DropdownMenuItem>

          <DropdownMenuItem
            className='cursor-pointer'
            onClick={(e) => {
              e.stopPropagation();
              onSubmitToSplash();
            }}
            disabled={!canSubmitToSplash(record)}
          >
            <RadioTower className='mr-2 h-4 w-4' aria-hidden='true' />
            <span>
              <Trans>Submit to Splash</Trans>
            </span>
          </DropdownMenuItem>

          <DropdownMenuItem
            className='cursor-pointer'
            onClick={(e) => {
              e.stopPropagation();
              setIsDeleteOpen(true);
            }}
            disabled={!canDeleteOffer(record)}
          >
            <TrashIcon className='mr-2 h-4 w-4' aria-hidden='true' />
            <span>
              <Trans>Delete</Trans>
            </span>
          </DropdownMenuItem>

          <DropdownMenuItem
            className='cursor-pointer'
            onClick={(e) => {
              e.stopPropagation();
              setIsCancelOpen(true);
            }}
            disabled={!canCancelOffer(record) || isTransactionDisabled}
          >
            <CircleOff className='mr-2 h-4 w-4' aria-hidden='true' />
            {isReclaim ? <Trans>Reclaim Funds</Trans> : <Trans>Cancel</Trans>}
          </DropdownMenuItem>

          <DropdownMenuSeparator />

          <DropdownMenuItem
            className='cursor-pointer'
            onClick={(e) => {
              e.stopPropagation();
              writeText(record.offer_id);
            }}
          >
            <Tags className='mr-2 h-4 w-4' />
            <span>
              <Trans>Copy ID</Trans>
            </span>
          </DropdownMenuItem>
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );

  return (
    <>
      <SelectableCard
        selectionState={selectionState}
        className='rounded-lg transition-all'
        ariaLabel={
          size === CardSize.Small ? offerSummaryLabel(record) : undefined
        }
        onOpen={() => navigate(`/offers/view_saved/${record.offer_id.trim()}`)}
      >
        {size === CardSize.Small ? (
          <OfferTileCard
            record={record}
            selectionState={selectionState}
            content={actions}
          />
        ) : (
          <OfferSummaryCard
            record={record}
            selectionState={selectionState}
            content={actions}
          />
        )}
      </SelectableCard>

      <DeleteOfferDialog
        open={isDeleteOpen}
        onOpenChange={setIsDeleteOpen}
        offerCount={1}
        onDelete={() => {
          deleteOffers([record.offer_id])
            .then(refresh)
            .catch(addError)
            .finally(() => setIsDeleteOpen(false));
        }}
      />

      <CancelOffersFlow
        open={isCancelOpen}
        onOpenChange={setIsCancelOpen}
        offers={[record]}
        onConfirm={refresh}
        {...(isPartialOffer(record) && partialCancelText(isReclaim))}
      />
    </>
  );
}
