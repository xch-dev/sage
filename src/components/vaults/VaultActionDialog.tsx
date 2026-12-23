import { Amount, VaultPayer } from '@/bindings';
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
import { useBiometric } from '@/hooks/useBiometric';
import { useVaultPayment, VaultPaymentParams } from '@/hooks/useVaultPayment';
import { toCustomError } from '@/lib/errors';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { PropsWithChildren, ReactNode, useState } from 'react';
import { VaultPaymentPanel } from './VaultPaymentPanel';

interface VaultActionDialogProps {
  onClose: () => void;
  title: ReactNode;
  description: ReactNode;
  submitLabel: ReactNode;
  isDestructive?: boolean;
  /** Whether the vault can pay with its own coins. Otherwise a wallet has to. */
  canVaultPay: boolean;
  /** Whether something else has to be agreed to first. */
  isBlocked?: boolean;
  /** Does it, or only finds out what it costs if it isn't submitted. */
  request: (
    params: VaultPaymentParams,
  ) => Promise<{ fee: Amount; payer: VaultPayer | null }>;
  onDone: () => void;
}

/** Explains something that's done to a vault, shows what it costs, and does it. */
export function VaultActionDialog({
  onClose,
  title,
  description,
  submitLabel,
  isDestructive = false,
  canVaultPay,
  isBlocked = false,
  request,
  onDone,
  children,
}: PropsWithChildren<VaultActionDialogProps>) {
  const { promptIfEnabled } = useBiometric();
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const payment = useVaultPayment({ canVaultPay, key: 'open', request });

  const submit = async () => {
    const { confirmed } = payment;
    if (!confirmed || !(await promptIfEnabled())) return;
    setPending(true);
    setSubmitError(null);

    try {
      await request({ ...confirmed, auto_submit: true });
      onDone();
      onClose();
    } catch (error) {
      setSubmitError(toCustomError(error).reason);
    } finally {
      setPending(false);
    }
  };

  return (
    <Dialog open onOpenChange={(open) => !open && !pending && onClose()}>
      <DialogContent className='max-h-[90dvh] overflow-y-auto'>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        {children}
        <VaultPaymentPanel payment={payment} error={submitError} />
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
            disabled={!payment.confirmed || isBlocked}
            onClick={submit}
          >
            {submitLabel}
          </LoadingButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
