import { describe, expect, it } from 'vitest';
import { approveChiaNamespace } from './namespaces';

const chains = ['chia:mainnet'];

describe('approveChiaNamespace', () => {
  it('approves only the methods Sage implements from a current client', () => {
    // WalletConnect 2.x clients move every required namespace into the
    // optional ones before proposing a session.
    expect(
      approveChiaNamespace(
        {},
        {
          chia: {
            chains,
            methods: [
              'chip0002_getAssetBalance',
              'chia_getWalletBalance',
              'chia_createOffer',
            ],
            events: [],
          },
        },
      ).methods,
    ).toEqual(['chip0002_getAssetBalance', 'chia_createOffer']);
  });

  it('approves only the optional methods Sage implements', () => {
    expect(
      approveChiaNamespace(
        { chia: { chains, methods: ['chip0002_getAssetBalance'], events: [] } },
        {
          chia: {
            chains,
            methods: ['chia_getNfts', 'chia_notAMethod', 'toString'],
            events: [],
          },
        },
      ).methods,
    ).toEqual(['chip0002_getAssetBalance', 'chia_getNfts']);
  });

  it('approves every required method, even one Sage lacks', () => {
    // The WalletConnect client refuses an approval missing a required method.
    expect(
      approveChiaNamespace(
        {
          chia: {
            chains,
            methods: ['chia_notAMethod', 'chip0002_chainId'],
            events: ['chainChanged'],
          },
        },
        {},
      ),
    ).toEqual({
      methods: ['chia_notAMethod', 'chip0002_chainId'],
      events: ['chainChanged'],
    });
  });

  it('lists a method asked for twice once', () => {
    expect(
      approveChiaNamespace(
        { chia: { chains, methods: ['chia_getNfts'], events: [] } },
        { chia: { chains, methods: ['chia_getNfts'], events: [] } },
      ).methods,
    ).toEqual(['chia_getNfts']);
  });

  it('filters a proposal with only optional methods', () => {
    expect(
      approveChiaNamespace(
        {},
        {
          chia: {
            chains: ['chia:testnet'],
            methods: ['chia_getAddress', 'chia_notAMethod'],
            events: ['chainChanged'],
          },
        },
      ),
    ).toEqual({ methods: ['chia_getAddress'], events: [] });
  });

  it('rejects a proposal without a chia namespace', () => {
    expect(() =>
      approveChiaNamespace(
        { eip155: { chains: ['eip155:1'], methods: [], events: [] } },
        undefined,
      ),
    ).toThrow('Missing required chia namespace');
  });

  it('rejects a chain Sage does not support', () => {
    expect(() =>
      approveChiaNamespace(
        { chia: { chains: ['chia:other'], methods: [], events: [] } },
        {},
      ),
    ).toThrow('Chain not supported');
  });
});
