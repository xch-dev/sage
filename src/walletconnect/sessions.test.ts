import { describe, expect, it } from 'vitest';
import {
  canQueueRequest,
  isSessionForAccount,
  MAX_PENDING_REQUESTS_PER_SESSION,
  walletAccount,
} from './sessions';

function session(...accounts: string[]) {
  return { namespaces: { chia: { accounts, methods: [], events: [] } } };
}

describe('isSessionForAccount', () => {
  it('accepts the wallet and network the session was approved for', () => {
    expect(
      isSessionForAccount(
        session('chia:mainnet:1234'),
        walletAccount('mainnet', 1234),
      ),
    ).toBe(true);
  });

  it('refuses another wallet', () => {
    expect(
      isSessionForAccount(
        session('chia:mainnet:1234'),
        walletAccount('mainnet', 5678),
      ),
    ).toBe(false);
  });

  it('refuses the same wallet on another network', () => {
    expect(
      isSessionForAccount(
        session('chia:mainnet:1234'),
        walletAccount('testnet', 1234),
      ),
    ).toBe(false);
  });

  it('refuses a fingerprint that only starts the same', () => {
    expect(
      isSessionForAccount(
        session('chia:mainnet:12345'),
        walletAccount('mainnet', 1234),
      ),
    ).toBe(false);
  });

  it('refuses a missing session or one without a chia namespace', () => {
    expect(isSessionForAccount(undefined, 'chia:mainnet:1234')).toBe(false);
    expect(isSessionForAccount({ namespaces: {} }, 'chia:mainnet:1234')).toBe(
      false,
    );
  });

  it('matches the account Sage approves sessions for', () => {
    expect(
      isSessionForAccount(
        session('chia:testnet:42'),
        walletAccount('testnet', 42),
      ),
    ).toBe(true);
  });
});

describe('canQueueRequest', () => {
  it('caps the requests waiting per session', () => {
    const pending = Array.from(
      { length: MAX_PENDING_REQUESTS_PER_SESSION },
      () => ({ topic: 'a' }),
    );

    expect(canQueueRequest(pending.slice(1), 'a')).toBe(true);
    expect(canQueueRequest(pending, 'a')).toBe(false);
    // Other sessions have their own allowance.
    expect(canQueueRequest(pending, 'b')).toBe(true);
  });
});
