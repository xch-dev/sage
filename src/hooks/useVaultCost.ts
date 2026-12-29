import { Amount, VaultPayer } from '@/bindings';
import { CustomError } from '@/contexts/ErrorContext';
import { useNetworkUnit } from '@/hooks/useNetworkUnit';
import { toCustomError } from '@/lib/errors';
import { FeeParams, feeParams, isAutoFee, isValidAutoFee } from '@/lib/fees';
import { useEffect, useMemo, useRef, useState } from 'react';

const DELAY = 300;

/** What something costs, by asking for it without submitting anything. */
export interface VaultCost<T> {
  /** `null` until it's known for what's entered right now. */
  cost: T | null;
  error: string | null;
  errorKind: CustomError['kind'] | null;
}

/**
 * Finds out what something that's done to a vault costs, whenever the fee or `key` changes. `key`
 * stands for everything else that the request depends on, and nothing is asked while it's `null`.
 */
export function useVaultCost<
  T extends { fee: Amount; payer: VaultPayer | null },
>(
  fee: string,
  key: string | null,
  request: (fee: FeeParams) => Promise<T>,
): VaultCost<T> {
  const { precision } = useNetworkUnit();
  const [result, setResult] = useState<{ key: object } & VaultCost<T>>();
  const latestRequest = useRef(request);
  latestRequest.current = request;

  const isValid = isAutoFee(fee) ? isValidAutoFee(fee) : fee !== '';
  // Leaving review invalidates the preview, even when the next review uses the same fee.
  // Object identity distinguishes those visits without putting recovery words in a key.
  const fullKey = useMemo(
    () => (key === null || !isValid ? null : { key, fee, precision }),
    [key, fee, precision, isValid],
  );

  useEffect(() => {
    if (fullKey === null) return;

    let isCancelled = false;
    const timeout = setTimeout(() => {
      feeParams(fee, precision)
        .then((params) => latestRequest.current(params))
        .then((cost) => ({
          key: fullKey,
          cost,
          error: null,
          errorKind: null,
        }))
        .catch((error) => {
          const { reason, kind } = toCustomError(error);
          return { key: fullKey, cost: null, error: reason, errorKind: kind };
        })
        .then((result) => {
          if (!isCancelled) setResult(result);
        });
    }, DELAY);

    return () => {
      isCancelled = true;
      clearTimeout(timeout);
    };
  }, [fullKey, fee, precision]);

  return result?.key === fullKey && result
    ? result
    : { cost: null, error: null, errorKind: null };
}
