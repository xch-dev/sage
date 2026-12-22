import { KeyInfo, WalletInfo } from '@/bindings';

/** The addresses a watch wallet watches, or `null` for other kinds of wallets. */
export function watchedAddresses(wallet: WalletInfo | null): string[] | null {
  if (wallet === null || wallet.kind === 'bls') return null;
  return wallet.kind.watch.addresses;
}

/** What Sage can do with a wallet: sign for it, only see it because its keys are elsewhere, or only
 *  watch its addresses. */
export type WalletAccess = 'signing' | 'cold' | 'watch';

/** `key` is the wallet's keychain entry, `null` if it has none, or `undefined` while the keychain is
 *  loading, which gives `null` so that a wallet isn't briefly shown as cold. */
export function walletAccess(
  wallet: WalletInfo,
  key: KeyInfo | null | undefined,
): WalletAccess | null {
  if (watchedAddresses(wallet) !== null) return 'watch';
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
