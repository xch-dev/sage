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
  // The sync state is replaced on every update, even though the unit in it stays the same.
  const { ticker, precision } = useWalletState().sync.unit;

  return useMemo(() => {
    const transaction = calculateTransaction({ ticker, precision }, summary);
    return { transaction, sent: groupSentAssets(transaction.created) };
  }, [ticker, precision, summary]);
}
