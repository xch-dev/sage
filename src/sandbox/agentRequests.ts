import type { AgentApprovalBody, AgentApprovalView } from '@/bindings';

export type WaitingRequest = AgentApprovalView;
export type SampleRequest = Exclude<AgentApprovalBody['kind'], 'getSecretKey'>;

const ADDRESS =
  'txch1sntd5k68tqrklyn2wzchwdguz8xtcj05c7clldc7fuh8xfemvqlqvfyqz5';
const EXPIRES_IN_MS = 180_000;

const EXPIRES_AT_SECOND = 1_900_000_000;

const OFFERED_XCH = {
  kind: 'xch',
  assetId: null,
  name: 'Testnet Chia',
  ticker: 'TXCH',
  precision: 12,
  precisionKnown: true,
  impersonatesXch: false,
  amount: '1000000000000',
  royalty: '0',
  total: '1000000000000',
} as const;

/** ASCII only. */
function hex(text: string): string {
  return Array.from(text, (char) =>
    char.charCodeAt(0).toString(16).padStart(2, '0'),
  ).join('');
}

const REQUESTED_CAT = {
  ...OFFERED_XCH,
  kind: 'cat',
  assetId: 'c5'.repeat(32),
  name: 'Spacebucks',
  ticker: 'SBX',
  precision: 3,
  amount: '250000',
  total: '250000',
} as const;

function sampleBody(kind: SampleRequest): AgentApprovalBody {
  const xch = {
    assetId: null,
    name: 'Testnet Chia',
    ticker: 'TXCH',
    precision: 12,
    kind: 'token',
    impersonatesXch: false,
  } as const;

  switch (kind) {
    case 'sendXch':
      return {
        kind,
        summary: {
          address: ADDRESS,
          amount: '250000000000',
          fee: '10000000',
          memos: [hex('Invoice 1042, December hosting')],
        },
        ticker: 'TXCH',
      };
    case 'permissionGrants':
      return {
        kind,
        capabilities: [
          {
            key: 'wallet.get_contacts',
            label: 'Read address book',
            description:
              'Read the contacts in the address book, which every wallet on this network shares.',
            externallyObservable: false,
            revealsSecrets: false,
            group: 'read',
            levels: ['readOnly', 'transact'],
          },
          {
            key: 'wallet.send_xch',
            label: 'Send XCH',
            description: 'Ask you to approve sending XCH',
            externallyObservable: true,
            revealsSecrets: false,
            group: 'actAsking',
            levels: ['transact'],
          },
        ],
      };
    case 'signMessage':
      return {
        kind,
        message: 'Sign in to example.com\nNonce: 4f1c9a',
        publicKey: `0x${'a1'.repeat(48)}`,
      };
    case 'signCoinSpends':
      return {
        kind,
        partialSign: false,
        ticker: 'TXCH',
        summary: {
          fee: '10000000',
          declaredFee: '10000000',
          inputs: [
            {
              coinId: `0x${'1b'.repeat(32)}`,
              amount: '1000000000000',
              address: ADDRESS,
              asset: xch,
              outputs: [
                {
                  coinId: `0x${'2c'.repeat(32)}`,
                  amount: '999990000000',
                  address: ADDRESS,
                  receiving: true,
                  burning: false,
                },
              ],
            },
          ],
        },
      };
    case 'createOffer':
      return {
        kind,
        summary: {
          offered: [OFFERED_XCH],
          requested: [REQUESTED_CAT],
          fee: '0',
          feeTicker: 'TXCH',
          preSplitFee: null,
          expiresAtSecond: null,
        },
      };
    case 'createPartialOffer':
      return {
        kind,
        summary: {
          offered: OFFERED_XCH,
          requested: REQUESTED_CAT,
          requestedRevocationAddress: null,
          smallestFill: '1000',
          requiredFee: null,
          fee: '10000000',
          feeTicker: 'TXCH',
          feePrecision: 12,
          expiresAtSecond: EXPIRES_AT_SECOND,
        },
      };
  }
}

/** A request as Sage would build it for the open wallet. */
export function sampleRequest(
  kind: SampleRequest,
  wallet: { name: string; fingerprint: number },
): WaitingRequest {
  const now = Date.now();
  return {
    id: crypto.randomUUID(),
    agentId: 'sample',
    agentName: 'Claude Code',
    agentCreatedAtMs: now - 86_400_000,
    agentNameShared: false,
    fingerprint: wallet.fingerprint,
    walletName: wallet.name,
    network: 'testnet11',
    body: sampleBody(kind),
    createdAtMs: now,
    expiresAtMs: now + EXPIRES_IN_MS,
    earlier: null,
    similarApprovedAtMs: null,
  };
}
