import { TransactionSummary } from '@/bindings';
import {
  CalculatedTransaction,
  calculateTransaction,
  groupSentAssets,
  SentAssetGroup,
} from '@/lib/transactionSummary';
import { useWalletState } from '@/state';
import { useMemo } from 'react';

/** The coins in a transaction, and what it sends to other people. */
export function useTransactionSummary(summary: TransactionSummary): {
  transaction: CalculatedTransaction;
  sent: SentAssetGroup[];
} {
  const { unit } = useWalletState().sync;

  return useMemo(() => {
    const transaction = calculateTransaction(unit, summary);
    return { transaction, sent: groupSentAssets(transaction.created) };
  }, [unit, summary]);
}
