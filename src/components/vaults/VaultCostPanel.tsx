import { Amount, VaultPayer } from '@/bindings';
import { NumberFormat } from '@/components/NumberFormat';
import { DetailLine, Panel } from '@/components/PageLayout';
import { Label } from '@/components/ui/label';
import { FeeAmountInput } from '@/components/ui/masked-input';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { WalletEmoji } from '@/components/WalletEmoji';
import { useNetworkUnit } from '@/hooks/useNetworkUnit';
import { VaultCost } from '@/hooks/useVaultCost';
import { fromMojos } from '@/lib/utils';
import { Trans } from '@lingui/react/macro';
import { PropsWithChildren, ReactNode, useId } from 'react';

/** An amount of the network's own currency. */
export function UnitAmount({ amount }: { amount: Amount }) {
  const unit = useNetworkUnit();

  return (
    <>
      <NumberFormat
        value={fromMojos(amount, unit.precision)}
        minimumFractionDigits={0}
        maximumFractionDigits={unit.precision}
      />{' '}
      {unit.ticker}
    </>
  );
}

/** The select value of a vault that pays for itself. */
const THIS_VAULT = 'vault';

interface VaultCostPanelProps {
  fee: string;
  onFeeChange: (fee: string) => void;
  cost: Pick<
    VaultCost<{ fee: Amount; payer: VaultPayer | null }>,
    'cost' | 'error'
  >;
  /** The wallets that can pay, if it isn't clear already who does. */
  payers?: VaultPayer[];
  /** Whether the vault can pay with its own coins, which it does unless a wallet is picked. */
  canVaultPay?: boolean;
  /** Which wallet was picked, if the user picked one. */
  payer?: number | null;
  onPayerChange?: (fingerprint: number | null) => void;
  /** What to know about who pays. */
  note?: ReactNode;
}

/** What something that's done to a vault costs, and who pays for it. */
export function VaultCostPanel({
  fee,
  onFeeChange,
  cost: { cost, error },
  payers = [],
  canVaultPay = false,
  payer = null,
  onPayerChange,
  note,
  children,
}: PropsWithChildren<VaultCostPanelProps>) {
  const id = useId();
  const defaultPayer = canVaultPay
    ? THIS_VAULT
    : (cost?.payer?.fingerprint ?? payers[0]?.fingerprint)?.toString();

  return (
    <Panel title={<Trans>Cost</Trans>}>
      <div className='space-y-1.5'>
        <Label htmlFor={`${id}-fee`}>
          <Trans>Network fee</Trans>
        </Label>
        <FeeAmountInput
          id={`${id}-fee`}
          value={fee}
          onValueChange={(values) => onFeeChange(values.value)}
        />
      </div>
      <div className='space-y-2' aria-live='polite'>
        <DetailLine label={<Trans>You pay</Trans>}>
          {cost ? <UnitAmount amount={cost.fee} /> : error ? '—' : '…'}
        </DetailLine>
        {children}
      </div>
      {error && (
        <p
          role='alert'
          className='tone-danger rounded-md border px-3 py-2 text-sm'
        >
          {error}
        </p>
      )}
      {payers.length > 0 && onPayerChange && (
        <div className='space-y-1.5'>
          <Label htmlFor={`${id}-payer`}>
            <Trans>Paid by</Trans>
          </Label>
          <Select
            value={payer?.toString() ?? defaultPayer}
            onValueChange={(value) =>
              onPayerChange(value === THIS_VAULT ? null : Number(value))
            }
          >
            <SelectTrigger id={`${id}-payer`} className='h-auto min-h-11'>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {canVaultPay && (
                <SelectItem value={THIS_VAULT}>
                  <Trans>This vault</Trans>
                </SelectItem>
              )}
              {payers.map((wallet) => (
                <SelectItem
                  key={wallet.fingerprint}
                  value={wallet.fingerprint.toString()}
                >
                  <span className='flex items-center gap-2 text-left'>
                    <WalletEmoji emoji={wallet.emoji} />
                    <span>
                      <span className='block font-medium'>{wallet.name}</span>
                      <span className='block text-xs text-muted-foreground'>
                        <Trans>
                          <UnitAmount amount={wallet.balance} /> available
                        </Trans>
                      </span>
                    </span>
                  </span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      )}
      {note && <p className='text-sm text-muted-foreground'>{note}</p>}
    </Panel>
  );
}
