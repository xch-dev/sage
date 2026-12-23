import { AddressCard } from '@/components/AddressCard';
import { NoAddressYet } from '@/components/NoAddressYet';
import { ActionBar } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { useWalletState } from '@/state';
import { Trans } from '@lingui/react/macro';
import { useNavigate } from 'react-router-dom';

export function ReceiveDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const { receive_address: address, unit } = useWalletState().sync;
  const ticker = unit.ticker;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent variant='sheet'>
        <DialogHeader className='shrink-0 p-5 pb-3'>
          <DialogTitle>
            <Trans>Receive</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>Send {ticker}, tokens, or NFTs to this address.</Trans>
          </DialogDescription>
        </DialogHeader>
        <div className='min-h-0 flex-1 overflow-y-auto px-5 pb-5'>
          {address && address !== 'Unknown' ? (
            <AddressCard address={address} />
          ) : (
            <p role='status' className='text-sm text-muted-foreground'>
              <NoAddressYet />
            </p>
          )}
        </div>
        <ActionBar className='shrink-0 border-t p-4'>
          <Button variant='ghost' onClick={() => navigate('/addresses')}>
            <Trans>Use Another Address</Trans>
          </Button>
          <Button variant='outline' onClick={() => onOpenChange(false)}>
            <Trans>Done</Trans>
          </Button>
        </ActionBar>
      </DialogContent>
    </Dialog>
  );
}
