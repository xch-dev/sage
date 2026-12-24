// @vitest-environment jsdom

import { TransactionSummary, Unit } from '@/bindings';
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

  describe('coins that are not listed', () => {
    const unlisted = (inputs: unknown[]) =>
      calculateTransaction(xch, {
        fee: 0,
        handles: [],
        inputs,
      } as unknown as TransactionSummary).unlistedCoins;
    const unknown = (coin_id: string, outputs: unknown[]) => ({
      ...input(coin_id, 0, outputs),
      asset: null,
    });

    it('leaves out the launchers of something new', () => {
      expect(
        unlisted([
          input('base', 5, [output('intermediate', 0), output('change', 4)]),
          unknown('intermediate', [output('launcher', 1)]),
          unknown('launcher', [output('nft', 1)]),
          {
            ...input('nft', 1, [output('minted', 1)]),
            asset: { asset_id: 'nft1', kind: 'nft' },
          },
        ]),
      ).toBe(0);
    });

    it("counts someone else's coins", () => {
      expect(
        unlisted([
          input('base', 5, [output('change', 5)]),
          unknown('theirs', [output('payment', 1)]),
          unknown('no outputs', []),
        ]),
      ).toBe(2);
    });

    it.each([
      [
        "wasn't made here, although its output is spent here",
        unknown('theirs', [output('nft', 1)]),
      ],
      ['was made here but has no outputs', unknown('made here', [])],
      [
        'was made here but only has one of its outputs spent here',
        unknown('made here', [output('nft', 1), output('elsewhere', 1)]),
      ],
    ])('counts a coin that %s', (_, coin) => {
      expect(
        unlisted([
          input('base', 5, [output('made here', 5)]),
          coin,
          input('nft', 1, []),
        ]),
      ).toBe(1);
    });

    it("counts a coin made here whose own outputs aren't accounted for", () => {
      expect(
        unlisted([
          input('base', 5, [output('puzzle', 5)]),
          unknown('puzzle', [output('elsewhere', 5)]),
        ]),
      ).toBe(1);
    });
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
