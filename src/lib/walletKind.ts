import { KeyInfo, WalletInfo, WalletKind } from '@/bindings';

/** The addresses a watch wallet watches, or `null` for other kinds of wallets. */
export function watchedAddresses(wallet: WalletInfo | null): string[] | null {
  if (wallet === null || wallet.kind === 'bls') return null;
  return 'watch' in wallet.kind ? wallet.kind.watch.addresses : null;
}

/** A vault's IDs and the keys Sage has for it, or `null` for other kinds of wallets. */
export function vaultDetails(
  wallet: WalletInfo | null,
): Extract<WalletKind, { vault: unknown }>['vault'] | null {
  if (wallet === null || wallet.kind === 'bls') return null;
  return 'vault' in wallet.kind ? wallet.kind.vault : null;
}

/** What Sage can do with a wallet: sign for it, only see it because its keys are elsewhere, or only
 *  watch its addresses. Vaults are told apart from wallets with a single key, whether or not Sage
 *  has keys for them. */
export type WalletAccess =
  'signing' | 'cold' | 'watch' | 'vault' | 'view_only_vault';

/** `key` is the wallet's keychain entry, `null` if it has none, or `undefined` while the keychain is
 *  loading, which gives `null` so that a wallet isn't briefly shown as cold. */
export function walletAccess(
  wallet: WalletInfo,
  key: KeyInfo | null | undefined,
): WalletAccess | null {
  if (watchedAddresses(wallet) !== null) return 'watch';
  const vault = vaultDetails(wallet);
  if (vault !== null)
    return vault.keys.length > 0 ? 'vault' : 'view_only_vault';
  if (key === undefined) return null;
  return key?.has_secrets ? 'signing' : 'cold';
}

/** Splits pasted text into addresses, which can be separated by whitespace or
 *  commas. */
export function splitAddresses(text: string): string[] {
  return text
    .split(/[\s,]+/)
    .map((address) => address.trim())
    .filter((address) => address.length > 0);
}
