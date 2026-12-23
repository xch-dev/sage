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
import { useDefaultFee } from '@/hooks/useDefaultFee';
import { useVaultCost } from '@/hooks/useVaultCost';
import { toCustomError } from '@/lib/errors';
import { FeeParams } from '@/lib/fees';
import { Amount } from '@/bindings';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { ReactNode, useState } from 'react';
import { VaultCostPanel } from './VaultCostPanel';

interface VaultFeeDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  description: ReactNode;
  submitLabel: ReactNode;
  isDestructive?: boolean;
  /** Does it, or only finds out the fee if it isn't submitted. */
  request: (fee: FeeParams, auto_submit: boolean) => Promise<{ fee: Amount }>;
  onDone: () => void;
}

/** Asks for the fee of something that's done to a vault, and does it. */
export function VaultFeeDialog({
  open,
  onOpenChange,
  title,
  description,
  submitLabel,
  isDestructive = false,
  request,
  onDone,
}: VaultFeeDialogProps) {
  const { promptIfEnabled } = useBiometric();
  const { fee: defaultFee } = useDefaultFee();
  const [fee, setFee] = useState(defaultFee);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);

  const cost = useVaultCost(fee, open ? 'open' : null, async (fee) => ({
    ...(await request(fee, false)),
    payer: null,
  }));

  const submit = async () => {
    if (!cost.cost || !(await promptIfEnabled())) return;
    setPending(true);
    setSubmitError(null);

    try {
      await request(
        { fee: cost.cost.fee.toString(), fee_per_cost: null },
        true,
      );
      onDone();
      onOpenChange(false);
    } catch (error) {
      setSubmitError(toCustomError(error).reason);
    } finally {
      setPending(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        <VaultCostPanel
          fee={fee}
          onFeeChange={setFee}
          cost={submitError ? { cost: cost.cost, error: submitError } : cost}
        />
        <DialogFooter className='gap-2'>
          <Button
            type='button'
            variant='outline'
            disabled={pending}
            onClick={() => onOpenChange(false)}
          >
            <Trans>Cancel</Trans>
          </Button>
          <LoadingButton
            type='button'
            variant={isDestructive ? 'destructive' : 'default'}
            loading={pending}
            loadingText={t`Submitting`}
            disabled={!cost.cost}
            onClick={submit}
          >
            {submitLabel}
          </LoadingButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
