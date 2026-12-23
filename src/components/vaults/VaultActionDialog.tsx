import { Amount, VaultPayer } from '@/bindings';
import { useVaultPayment, VaultPaymentParams } from '@/hooks/useVaultPayment';
import { useVaultSubmit } from '@/hooks/useVaultSubmit';
import { PropsWithChildren, useState } from 'react';
import { VaultDialog, VaultDialogProps } from './VaultDialog';
import { VaultPaymentPanel } from './VaultPaymentPanel';

interface VaultActionDialogProps extends VaultDialogProps {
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
  canVaultPay,
  isBlocked = false,
  request,
  onDone,
  children,
  ...props
}: PropsWithChildren<VaultActionDialogProps>) {
  const [error, setError] = useState<string | null>(null);
  const { pending, submit } = useVaultSubmit(({ reason }) => setError(reason));
  const payment = useVaultPayment({ canVaultPay, key: 'open', request });
  const { confirmed } = payment;

  const confirm = () =>
    submit(async () => {
      if (!confirmed) return;
      setError(null);
      await request({ ...confirmed, auto_submit: true });
      onDone();
      props.onClose();
    });

  return (
    <VaultDialog
      {...props}
      isReady={confirmed !== null && !isBlocked}
      pending={pending}
      onSubmit={confirm}
    >
      {children}
      <VaultPaymentPanel payment={payment} error={error} />
    </VaultDialog>
  );
}
