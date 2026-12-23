import { Amount, VaultPayer } from '@/bindings';
import { useDefaultFee } from '@/hooks/useDefaultFee';
import { useVaultCost, VaultCost } from '@/hooks/useVaultCost';
import { useVaultPayers } from '@/hooks/useVaultPayers';
import { useState } from 'react';

interface Cost {
  fee: Amount;
  payer: VaultPayer | null;
}

export interface VaultPaymentParams {
  payer: number | null;
  fee: Amount;
  fee_per_cost: number | null;
  auto_submit: boolean;
}

export interface VaultPaymentState<T extends Cost = Cost> {
  fee: string;
  setFee: (fee: string) => void;
  payer: number | null;
  setPayer: (payer: number | null) => void;
  /** The wallets that have something to pay with. */
  payers: VaultPayer[];
  /** Every wallet that Sage can sign for, even if it has nothing. */
  wallets: VaultPayer[];
  canVaultPay: boolean;
  /** Whether it has to go without a fee, since nothing can pay for it. */
  isFree: boolean;
  cost: VaultCost<T>;
  /** Exactly what was shown, or `null` while that isn't known. */
  confirmed: Omit<VaultPaymentParams, 'auto_submit'> | null;
}

/**
 * Lets the user pick the fee of something that's done to a vault, and who pays for it. `key` stands
 * for everything else that `request` depends on, and nothing is asked while it's `null`.
 */
export function useVaultPayment<T extends Cost>({
  canVaultPay,
  key,
  request,
}: {
  canVaultPay: boolean;
  key: string | null;
  request: (params: VaultPaymentParams) => Promise<T>;
}): VaultPaymentState<T> {
  const { fee: defaultFee } = useDefaultFee();
  const loadedPayers = useVaultPayers();
  const [fee, setFee] = useState(defaultFee);
  const [payer, setPayer] = useState<number | null>(null);

  const payers = (loadedPayers ?? []).filter(
    ({ balance }) => BigInt(balance) > 0n,
  );
  const isLoading = loadedPayers === null;
  // It may take longer without a fee, so that's only for when there's no other way.
  const isFree = !canVaultPay && !isLoading && payers.length === 0;
  const effectiveFee = isFree ? '0' : fee;

  const cost = useVaultCost(
    effectiveFee,
    key === null || isLoading ? null : JSON.stringify([key, payer]),
    (fee) => request({ payer, ...fee, auto_submit: false }),
  );

  return {
    fee: effectiveFee,
    setFee,
    payer,
    setPayer,
    payers,
    wallets: loadedPayers ?? [],
    canVaultPay,
    isFree,
    cost,
    confirmed: cost.cost && {
      payer: payer ?? cost.cost.payer?.fingerprint ?? null,
      fee: cost.cost.fee.toString(),
      fee_per_cost: null,
    },
  };
}
