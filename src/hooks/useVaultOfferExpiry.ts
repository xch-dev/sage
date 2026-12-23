import { useWallet } from '@/contexts/WalletContext';
import { nowSeconds } from '@/lib/expiration';
import { VAULT_OFFER_DAYS } from '@/lib/vaults';
import { useEffect, useMemo } from 'react';

const VAULT_OFFER_SECONDS = VAULT_OFFER_DAYS * 24 * 60 * 60;

/**
 * When an offer that a site asks for expires. If it doesn't say, an offer from a vault gets the
 * default, which is made part of the request, so that what's approved is what was shown.
 */
export function useVaultOfferExpiry(
  expiresAt: number | undefined,
  onParamsChange: ((overrides: Record<string, unknown>) => void) | undefined,
) {
  const { isVault } = useWallet();
  const defaultExpiry = useMemo(() => nowSeconds() + VAULT_OFFER_SECONDS, []);
  const isDefault = isVault && expiresAt === undefined;

  useEffect(() => {
    if (isDefault) onParamsChange?.({ expiresAt: defaultExpiry });
  }, [isDefault, defaultExpiry, onParamsChange]);

  return { expiresAt: isDefault ? defaultExpiry : expiresAt, isDefault };
}
