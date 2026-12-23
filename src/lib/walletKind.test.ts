import { describe, expect, it } from 'vitest';
import { KeyInfo, WalletInfo, WalletKind } from '@/bindings';
import {
  splitAddresses,
  vaultDetails,
  walletAccess,
  watchedAddresses,
} from './walletKind';

function wallet(kind: WalletKind): WalletInfo {
  return {
    name: 'Wallet',
    fingerprint: 1,
    kind,
    network_id: 'mainnet',
    emoji: null,
  };
}

describe('wallet kinds', () => {
  it('only watch wallets have watched addresses', () => {
    expect(watchedAddresses(null)).toBeNull();
    expect(watchedAddresses(wallet('bls'))).toBeNull();
    expect(
      watchedAddresses(wallet({ watch: { addresses: ['xch1a', 'xch1b'] } })),
    ).toEqual(['xch1a', 'xch1b']);
  });

  it('tells wallets that can sign from cold and watch wallets', () => {
    const key = (has_secrets: boolean): KeyInfo => ({
      fingerprint: 1,
      kind: 'bls',
      public_key: '',
      has_secrets,
      used_by: [1],
    });

    expect(walletAccess(wallet('bls'), key(true))).toBe('signing');
    expect(walletAccess(wallet('bls'), key(false))).toBe('cold');
    expect(walletAccess(wallet('bls'), null)).toBe('cold');
    expect(walletAccess(wallet('bls'), undefined)).toBeNull();
    expect(
      walletAccess(wallet({ watch: { addresses: ['xch1a'] } }), undefined),
    ).toBe('watch');
  });

  it('tells vaults apart, with and without keys', () => {
    const vault = (keys: number[]) => {
      const details = { vault_id: 'vault1a', launcher_id: '00', keys };
      return wallet({ vault: details });
    };

    expect(vaultDetails(null)).toBeNull();
    expect(vaultDetails(wallet('bls'))).toBeNull();
    expect(
      vaultDetails(wallet({ watch: { addresses: ['xch1a'] } })),
    ).toBeNull();
    expect(vaultDetails(vault([2]))?.keys).toEqual([2]);
    expect(watchedAddresses(vault([2]))).toBeNull();

    // The keychain has no entry with a vault's own fingerprint.
    expect(walletAccess(vault([2]), null)).toBe('vault');
    expect(walletAccess(vault([]), undefined)).toBe('view_only_vault');
  });

  it('splits pasted addresses', () => {
    expect(splitAddresses(' xch1a,xch1b\n xch1c\t, ')).toEqual([
      'xch1a',
      'xch1b',
      'xch1c',
    ]);
    expect(splitAddresses('   ')).toEqual([]);
  });
});
