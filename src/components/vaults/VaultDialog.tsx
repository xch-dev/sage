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
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { PropsWithChildren, ReactNode } from 'react';

export interface VaultDialogProps {
  onClose: () => void;
  title: ReactNode;
  description: ReactNode;
  submitLabel: ReactNode;
  isDestructive?: boolean;
}

/** Asks before something is done to a vault. It stays open while that's submitted, so that an error
 *  isn't lost. */
export function VaultDialog({
  onClose,
  title,
  description,
  submitLabel,
  isDestructive = false,
  isReady,
  pending,
  onSubmit,
  children,
}: PropsWithChildren<
  VaultDialogProps & {
    isReady: boolean;
    pending: boolean;
    onSubmit: () => void;
  }
>) {
  return (
    <Dialog open onOpenChange={(open) => !open && !pending && onClose()}>
      <DialogContent className='max-h-[90dvh] overflow-y-auto'>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        {children}
        <DialogFooter className='gap-2'>
          <Button
            type='button'
            variant='outline'
            disabled={pending}
            onClick={onClose}
          >
            <Trans>Cancel</Trans>
          </Button>
          <LoadingButton
            type='button'
            variant={isDestructive ? 'destructive' : 'default'}
            loading={pending}
            loadingText={t`Submitting`}
            disabled={!isReady}
            onClick={onSubmit}
          >
            {submitLabel}
          </LoadingButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
