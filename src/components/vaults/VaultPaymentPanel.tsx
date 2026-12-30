import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { VaultPaymentState } from '@/hooks/useVaultPayment';
import { Trans } from '@lingui/react/macro';
import { Info } from 'lucide-react';
import { VaultCostPanel } from './VaultCostPanel';

/** The fee of something that's done to a vault, and who pays for it. */
export function VaultPaymentPanel({
  payment: { fee, setFee, payer, setPayer, payers, canVaultPay, isFree, cost },
  error = null,
}: {
  payment: VaultPaymentState;
  /** Why it couldn't be submitted. */
  error?: string | null;
}) {
  if (isFree) {
    const reason = error ?? cost.error;

    return (
      <Alert>
        <Info className='h-4 w-4' />
        <AlertTitle>
          <Trans>No Network Fee</Trans>
        </AlertTitle>
        <AlertDescription>
          <Trans>
            The vault can&apos;t pay for this, and none of your wallets has
            anything to pay with. You can continue without a fee, but it may
            take longer.
          </Trans>
          {reason && (
            <p role='alert' className='mt-2 text-foreground'>
              {reason}
            </p>
          )}
        </AlertDescription>
      </Alert>
    );
  }

  return (
    <VaultCostPanel
      fee={fee}
      onFeeChange={setFee}
      cost={error ? { cost: cost.cost, error } : cost}
      payers={payers}
      canVaultPay={canVaultPay}
      payer={payer}
      onPayerChange={setPayer}
      note={
        canVaultPay ? undefined : (
          <Trans>
            A recovery can&apos;t spend the vault&apos;s own funds, so another
            wallet pays. Anyone can see that it did.
          </Trans>
        )
      }
    />
  );
}
