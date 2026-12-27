// @vitest-environment jsdom

import { TransactionOutput, TransactionSummary, Unit } from '@/bindings';
import { i18n } from '@lingui/core';
import BigNumber from 'bignumber.js';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { calculateTransaction, groupSentAssets } from './transactionSummary';

const xch = { ticker: 'XCH', precision: 12 } as Unit;
const asset = { asset_id: null, kind: 'token' };

function output(coin_id: string, amount: number) {
  return { coin_id, amount, address: 'xch1', receiving: true, burning: false };
}

function input(coin_id: string, amount: number, outputs: unknown[]) {
  return { coin_id, amount, address: 'xch1', asset, outputs };
}

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en-US', messages: {} });
});

const notGuaranteed =
  "This payment isn't guaranteed. You might not receive it, even after you sign.";

describe('calculateTransaction', () => {
  it('does not report coins created and spent in the transaction as spent', () => {
    const summary = {
      fee: 0,
      handles: [],
      inputs: [
        input('base', 1, [output('settlement', 0), output('change', 1)]),
        input('settlement', 0, [output('payment', 5000)]),
        input('payment', 5000, []),
      ],
    } as unknown as TransactionSummary;

    const { spent, created } = calculateTransaction(xch, summary);

    expect(spent.map((coin) => coin.coinId)).toEqual(['base']);
    expect(created).toHaveLength(1);
  });

  it.each([null, 'xch1issuer'])(
    'reports whether a token is revocable by %s',
    (revocation_address) => {
      const summary = {
        fee: 0,
        handles: [],
        inputs: [
          {
            ...input('token', 1000, [output('received', 1000)]),
            asset: { asset_id: 'aa', kind: 'token', revocation_address },
          },
        ],
      } as unknown as TransactionSummary;

      const { spent, created } = calculateTransaction(xch, summary);

      expect([...spent, ...created].map((coin) => coin.isRevocable)).toEqual(
        Array(2).fill(revocation_address !== null),
      );
    },
  );

  it.each(['nft', 'did', 'option'])(
    'reports XCH that an %s sends elsewhere',
    (kind) => {
      const summary = {
        fee: 0,
        handles: [],
        inputs: [
          {
            ...input('singleton', 1, [
              output('singleton-child', 1),
              output('sent', 5000),
              output('nothing', 0),
            ]),
            asset: { asset_id: 'launcher', kind, name: 'Singleton' },
          },
        ],
      } as unknown as TransactionSummary;

      const { created } = calculateTransaction(xch, summary);

      expect(created).toHaveLength(2);
      expect(created[0].assetKey).toBe('xch');
      expect(created[0].fungible?.mojos.toNumber()).toBe(5000);
    },
  );

  it.each(['nft', 'did', 'option'])(
    'reports XCH that is sent inside an %s',
    (kind) => {
      const singleton = { asset_id: 'launcher', kind, name: 'Singleton' };
      const move = (from: number, to: number) => {
        const moved = { ...input('singleton', from, [output('child', to)]) };
        const { spent, created } = calculateTransaction(xch, {
          fee: 0,
          handles: [],
          inputs: [{ ...moved, asset: singleton }],
        } as unknown as TransactionSummary);
        return [spent, created].map((coins) => coins.map((coin) => coin.label));
      };

      expect(move(1, 1)).toEqual([['Singleton'], ['Singleton']]);
      expect(move(1, 500_000_000_001)).toEqual([
        ['Singleton'],
        ['0.5 XCH', 'Singleton'],
      ]);
      expect(move(500_000_000_001, 1)).toEqual([
        ['0.5 XCH', 'Singleton'],
        ['Singleton'],
      ]);
    },
  );

  it.each([
    ['nothing else', []],
    ['a payment that is certain', [input('swap', 9000, [output('paid', 9)])]],
  ])(
    'warns about payments that are not guaranteed next to %s',
    (_, certain) => {
      const nft = { asset_id: 'launcher', kind: 'nft', name: 'Art' };
      const token = { asset_id: 'aa', kind: 'token', ticker: 'TST' };
      const summary = {
        fee: 5,
        declared_fee: 0,
        handles: [],
        inputs: certain,
      } as unknown as TransactionSummary;
      const { spent, created } = calculateTransaction(xch, {
        ...summary,
        unguaranteed_payments: [
          input('gift', 2e12, [output('xch', 1e12)]),
          { ...input('cat', 5000, [output('token', 5000)]), asset: token },
          { ...input('art', 1, [output('nft', 1)]), asset: nft },
        ],
      } as unknown as TransactionSummary);
      const expected = calculateTransaction(xch, summary);

      // Nothing else changes, and what others spend for the payments isn't listed.
      expect(spent).toEqual(expected.spent);
      expect(created.slice(0, expected.created.length)).toEqual(
        expected.created,
      );
      expect(expected.created.flatMap((coin) => coin.warnings)).toEqual([]);

      const payments = created.slice(expected.created.length);
      expect(payments.map(({ label, address }) => [label, address])).toEqual([
        ['1 XCH', 'You'],
        ['5 TST', 'You'],
        ['Art', 'You'],
      ]);
      for (const payment of payments) {
        expect(payment.warnings).toEqual([notGuaranteed]);
      }
      expect(groupSentAssets(created)).toEqual([]);
    },
  );

  it('keeps the other warnings of a payment that is not guaranteed', () => {
    const clawback = { sender_address: 'xch1a', receiver_address: 'xch1me' };
    const payment = { ...output('claim', 1000), receiving: false, clawback };
    const { created } = calculateTransaction(xch, {
      fee: 0,
      handles: [],
      inputs: [],
      unguaranteed_payments: [input('other', 1000, [payment])],
    } as unknown as TransactionSummary);

    expect(created[0].address).toBe('xch1me');
    expect(created[0].warnings).toHaveLength(2);
    // It isn't something that the wallet sends.
    expect(groupSentAssets(created)).toEqual([]);
  });
});

function send(address: string, amount: number | string) {
  return {
    coin_id: `${address}-${amount}`,
    amount,
    address,
    receiving: false,
    burning: false,
  };
}

function spend(coinAsset: unknown, outputs: ReturnType<typeof send>[]) {
  return {
    coin_id: 'parent',
    amount: BigNumber.sum(...outputs.map((output) => output.amount)),
    address: 'me',
    asset: coinAsset,
    outputs,
  };
}

function sentGroups(inputs: unknown[]) {
  const summary = {
    fee: 0,
    handles: [],
    inputs,
  } as unknown as TransactionSummary;
  const { created } = calculateTransaction(xch, summary);
  return groupSentAssets(created).map(({ badge, total, recipients }) => ({
    badge,
    total,
    recipients,
  }));
}

function cat(asset_id: string, name = 'Token', ticker = 'TKN') {
  return { asset_id, name, ticker, kind: 'token' };
}

describe('what others can do with an output', () => {
  const outputs = (kind: string, sent: TransactionOutput) => {
    const { created } = calculateTransaction(xch, {
      fee: 0,
      handles: [],
      inputs: [spend({ asset_id: 'id', name: 'Name', kind }, [sent])],
    } as unknown as TransactionSummary);
    return { created, sent: groupSentAssets(created) };
  };

  it('says that anyone can claim a coin for a trade', () => {
    const { created } = outputs('token', {
      ...send('settlement', 1000),
      purpose: 'trade',
    });

    expect(created[0].address).toBe('Whoever completes the trade');
  });

  it('says who a coin is meant for, and who can take it back', () => {
    const { created, sent } = outputs('token', {
      ...send('clawback', 1000),
      clawback: { sender_address: 'sender', receiver_address: 'me' },
    });

    expect(created[0].address).toBe('me');
    expect(created[0].toSelf).toBe(false);
    expect(created[0].warnings).toEqual([
      "Until it's claimed, this can be taken back by sender",
    ]);
    expect(sent[0].warnings).toEqual(created[0].warnings);
  });

  it('warns about a profile that others can recover, and the XCH in it', () => {
    const { created, sent } = outputs('did', {
      ...send('me', 1001),
      is_recoverable: true,
    });

    expect(created.map((coin) => coin.address)).toEqual(['me', 'me']);
    for (const { warnings } of [...created, ...sent]) {
      expect(warnings).toEqual([
        'Others can take over this profile, along with everything it holds.',
      ]);
    }
  });
});

describe('XCH that new tokens are made of', () => {
  it.each([
    ['XCH', asset],
    ['an NFT', { asset_id: 'id', name: 'Name', kind: 'nft' }],
  ])('is listed when it comes from %s', (_, from) => {
    const groups = sentGroups([
      spend(from, [{ ...send('issuer', 5000), coin_id: 'issuer' }]),
      {
        ...spend(cat('a1'), [send('alice', 2000), send('bob', 3000)]),
        coin_id: 'issuer',
      },
    ]);

    expect(groups).toEqual([
      {
        badge: 'Chia',
        total: '0.000000005 XCH',
        recipients: ['New TKN tokens'],
      },
      { badge: 'CAT Token', total: '5 TKN', recipients: ['alice', 'bob'] },
    ]);
  });
});

describe('groupSentAssets', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  function useLocale(locale: string) {
    vi.spyOn(navigator, 'language', 'get').mockReturnValue(locale);
  }

  it.each([
    ['en-US', '2,000 XCH', '3 TKN'],
    ['de-DE', '2.000 XCH', '3 TKN'],
  ])('sums every output of an asset in %s', (locale, xchTotal, catTotal) => {
    useLocale(locale);

    const groups = sentGroups([
      spend(asset, [
        send('alice', '1000000000000000'),
        send('bob', '999000000000000'),
        // A second output to the same address still counts.
        send('alice', '1000000000000'),
      ]),
      spend(cat('a1'), [send('alice', 1500), send('bob', 1500)]),
    ]);

    expect(groups).toEqual([
      { badge: 'Chia', total: xchTotal, recipients: ['alice', 'bob'] },
      { badge: 'CAT Token', total: catTotal, recipients: ['alice', 'bob'] },
    ]);
  });

  it('formats fractional totals with the locale decimal separator', () => {
    useLocale('de-DE');

    const groups = sentGroups([
      spend(cat('a1'), [
        send('alice', 1500),
        send('alice', 1500),
        send('bob', 250),
      ]),
    ]);

    expect(groups).toEqual([
      { badge: 'CAT Token', total: '3,25 TKN', recipients: ['alice', 'bob'] },
    ]);
  });

  it('leaves out outputs that come back to this wallet', () => {
    useLocale('en-US');

    const groups = sentGroups([
      spend(asset, [
        send('alice', '1000000000000'),
        { ...send('me', '4000000000000'), receiving: true },
      ]),
      spend(cat('a1'), [{ ...send('me', 1000), receiving: true }]),
    ]);

    expect(groups).toEqual([
      { badge: 'Chia', total: '1 XCH', recipients: ['alice'] },
    ]);
  });

  it('keeps burned outputs even when they are marked as receiving', () => {
    useLocale('en-US');

    const groups = sentGroups([
      spend(asset, [
        { ...send('me', '1000000000000'), receiving: true, burning: true },
      ]),
    ]);

    expect(groups).toEqual([
      { badge: 'Chia', total: '1 XCH', recipients: ['Permanently Burned'] },
    ]);
  });

  it('lists XCH before CATs and CATs before NFTs', () => {
    useLocale('en-US');

    const groups = sentGroups([
      spend({ asset_id: 'n1', name: 'Art', kind: 'nft' }, [send('alice', 1)]),
      spend(cat('a1'), [send('alice', 1000)]),
      spend(asset, [send('alice', '1000000000000')]),
    ]);

    expect(groups.map((group) => group.badge)).toEqual([
      'Chia',
      'CAT Token',
      'NFT',
    ]);
  });

  it('sums XCH amounts without floating point error', () => {
    useLocale('en-US');

    const groups = sentGroups([
      spend(asset, [
        send('alice', '100000000000'),
        send('bob', '200000000000'),
      ]),
    ]);

    expect(groups[0].total).toBe('0.3 XCH');
  });

  it('keeps CATs with the same name and ticker separate', () => {
    useLocale('en-US');

    const groups = sentGroups([
      spend(cat('a1'), [send('alice', 1000)]),
      spend(cat('a2'), [send('alice', 2000)]),
    ]);

    expect(groups.map((group) => group.total)).toEqual(['1 TKN', '2 TKN']);
  });

  it('combines outputs of one CAT spread across several coins', () => {
    useLocale('en-US');

    const groups = sentGroups([
      spend(cat('a1'), [send('alice', 1000)]),
      { ...spend(cat('a1'), [send('bob', 2000)]), coin_id: 'other' },
    ]);

    expect(groups).toEqual([
      { badge: 'CAT Token', total: '3 TKN', recipients: ['alice', 'bob'] },
    ]);
  });

  it('lists each NFT on its own, labelled by name', () => {
    useLocale('en-US');

    const groups = sentGroups([
      spend({ asset_id: 'n1', name: 'Cool NFT #1', kind: 'nft' }, [
        send('alice', 1),
      ]),
      spend({ asset_id: 'n2', name: 'Cool NFT #1', kind: 'nft' }, [
        send('bob', 1),
      ]),
    ]);

    expect(groups).toEqual([
      { badge: 'NFT', total: 'Cool NFT #1', recipients: ['alice'] },
      { badge: 'NFT', total: 'Cool NFT #1', recipients: ['bob'] },
    ]);
  });
});

it.each(['nft', 'did', 'option'])(
  'lists the XCH that a coin of %s pays',
  (kind) => {
    const summary = {
      fee: 0,
      handles: [],
      inputs: [
        input('xch', 10_000, []),
        {
          ...input('single', 1, [
            output('self', 1),
            { ...output('other', 10_000), address: 'xch2', receiving: false },
          ]),
          asset: { asset_id: 'one', name: 'One', kind },
        },
      ],
    } as unknown as TransactionSummary;
    const { created } = calculateTransaction(xch, summary);

    expect(created).toHaveLength(2);
    expect(groupSentAssets(created)).toMatchObject([
      { badge: 'Chia', total: '0.00000001 XCH', recipients: ['xch2'] },
    ]);
  },
);

it.each(['did', 'option'])('lists the XCH that goes along with %s', (kind) => {
  const { created } = calculateTransaction(xch, {
    fee: 0,
    handles: [],
    inputs: [
      {
        ...input('single', 1, [
          { ...output('sent', 10_001), receiving: false },
        ]),
        asset: { asset_id: 'one', name: 'One', kind },
      },
    ],
  } as unknown as TransactionSummary);

  expect(groupSentAssets(created)).toMatchObject([
    { badge: 'Chia', total: '0.00000001 XCH', recipients: ['xch1'] },
    { asset: { kind }, recipients: ['xch1'] },
  ]);
  expect(new Set(created.map((coin) => coin.coinId)).size).toBe(2);
});

it.each([
  ['a coin', input('base', 10_000, [output('token', 9000)])],
  [
    'an NFT',
    {
      ...input('base', 1, [output('token', 9000)]),
      asset: { asset_id: 'one', name: 'One', kind: 'nft' },
    },
  ],
])('lists the XCH that %s turns into tokens', (_, base) => {
  const { created } = calculateTransaction(xch, {
    fee: 0,
    handles: [],
    inputs: [
      base,
      {
        ...input('token', 9000, [output('received', 9000)]),
        asset: cat('a1'),
      },
    ],
  } as unknown as TransactionSummary);

  expect(created).toHaveLength(2);
  expect(groupSentAssets(created)).toMatchObject([
    {
      badge: 'Chia',
      total: '0.000000009 XCH',
      recipients: ['New TKN tokens'],
    },
  ]);
});

it.each([
  ['a new token', 1, true, '0.000000001 XCH'],
  ['an existing token', 1, false, '0.000000000999 XCH'],
])('lists the XCH that %s takes in', (_, held, isNew, total) => {
  const { created } = calculateTransaction(xch, {
    fee: 0,
    handles: [],
    inputs: [
      input('base', 1000, isNew ? [output('token', held)] : []),
      {
        ...input('token', held, [output('received', 1000)]),
        asset: cat('a1'),
      },
    ],
  } as unknown as TransactionSummary);

  expect(groupSentAssets(created)).toMatchObject([
    { badge: 'Chia', total, recipients: ['New TKN tokens'] },
  ]);
  expect(new Set(created.map((coin) => coin.coinId)).size).toBe(created.length);
});

it("doesn't list XCH for tokens that are only sent or melted", () => {
  const { created } = calculateTransaction(xch, {
    fee: 0,
    handles: [],
    inputs: [
      { ...input('one', 600, [output('sent', 700)]), asset: cat('a1') },
      { ...input('two', 400, [output('change', 200)]), asset: cat('a1') },
    ],
  } as unknown as TransactionSummary);

  expect(created.map((coin) => coin.badge)).not.toContain('Chia');
});

describe('what outputs are for', () => {
  function created(purpose: string, amount: number) {
    const summary = {
      fee: 0,
      handles: [],
      inputs: [
        input('base', 10, [
          { ...output('output', amount), receiving: false, purpose },
        ]),
      ],
    } as unknown as TransactionSummary;
    return calculateTransaction(xch, summary).created;
  }

  it("doesn't pass off a trade's address as somebody's", () => {
    const [group] = groupSentAssets(created('trade', 5));
    expect(group.recipients).toEqual(['Whoever completes the trade']);
  });

  it("doesn't say that a vault's marker is sent", () => {
    const coins = created('vault_marker', 0);
    expect(coins).toMatchObject([
      { address: 'Lets your recovery key find this vault', isMarker: true },
    ]);
    expect(groupSentAssets(coins)).toEqual([]);
  });
});
