import { Amount } from '@/bindings';
import { useDefaultFee } from '@/hooks/useDefaultFee';
import { useVaultCost } from '@/hooks/useVaultCost';
import { useVaultSubmit } from '@/hooks/useVaultSubmit';
import { FeeParams } from '@/lib/fees';
import { useState } from 'react';
import { VaultCostPanel } from './VaultCostPanel';
import { VaultDialog, VaultDialogProps } from './VaultDialog';

interface VaultFeeDialogProps extends VaultDialogProps {
  /** Does it, or only finds out the fee if it isn't submitted. */
  request: (fee: FeeParams, auto_submit: boolean) => Promise<{ fee: Amount }>;
  onDone: () => void;
}

/** Asks for the fee of something that's done to a vault, and does it. */
export function VaultFeeDialog({
  request,
  onDone,
  ...props
}: VaultFeeDialogProps) {
  const { fee: defaultFee } = useDefaultFee();
  const [fee, setFee] = useState(defaultFee);
  const [error, setError] = useState<string | null>(null);
  const { pending, submit } = useVaultSubmit(({ reason }) => setError(reason));

  const cost = useVaultCost(fee, 'open', async (fee) => ({
    ...(await request(fee, false)),
    payer: null,
  }));
  const confirmed = cost.cost;

  const confirm = () =>
    submit(async () => {
      if (!confirmed) return;
      setError(null);
      await request(
        { fee: confirmed.fee.toString(), fee_per_cost: null },
        true,
      );
      onDone();
      props.onClose();
    });

  return (
    <VaultDialog
      {...props}
      isReady={confirmed !== null}
      pending={pending}
      onSubmit={confirm}
    >
      <VaultCostPanel
        fee={fee}
        onFeeChange={setFee}
        cost={error ? { cost: confirmed, error } : cost}
      />
    </VaultDialog>
  );
}
