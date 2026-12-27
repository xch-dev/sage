// @vitest-environment jsdom

import { cleanup, render, screen } from '@testing-library/react';
import type { ComponentProps } from 'react';
import { afterEach, expect, it } from 'vitest';
import { SignCoinSpendsApprovalCard } from './SignCoinSpendsApprovalCard';

type Approval = ComponentProps<typeof SignCoinSpendsApprovalCard>['approval'];

const notGuaranteed =
  "This payment isn't guaranteed. You might not receive it, even after you sign.";

const xch = { assetId: null, ticker: 'TXCH', kind: 'token' };

function input(coinId: string, outputCoinId: string) {
  const output = {
    coinId: outputCoinId,
    amount: 1000,
    address: 'xch1me',
    receiving: true,
    burning: false,
    purpose: null,
    clawback: null,
    isRecoverable: false,
  };
  return {
    coinId,
    amount: 1000,
    address: 'xch1other',
    asset: xch,
    outputs: [output],
  };
}

function show(
  inputs: unknown[],
  unguaranteedPayments: unknown[],
  unaccounted: unknown[] = [],
  unidentified: unknown[] = [],
) {
  const summary = {
    fee: 0,
    declaredFee: 0,
    inputs,
    unguaranteedPayments,
    unaccounted,
    unidentified,
  };
  const approval = { kind: 'signCoinSpends', partialSign: false, summary };
  render(
    <SignCoinSpendsApprovalCard
      approval={approval as unknown as Approval}
      appName='Test'
    />,
  );
}

afterEach(cleanup);

it('only warns about payments that are not guaranteed', () => {
  show([input('own', 'change')], []);
  expect(screen.getByText(/Output 1 · Receiving/)).toBeTruthy();
  expect(screen.queryByText(notGuaranteed)).toBeNull();
  cleanup();

  show([input('own', 'change')], [input('gift', 'paid')]);
  expect(screen.getByText(/Output 1 · Receiving/)).toBeTruthy();
  expect(screen.getByText(/Payment · Receiving/)).toBeTruthy();
  expect(screen.getAllByText(notGuaranteed)).toHaveLength(1);
});

it('does not say that the wallet receives a coin that is spent again', () => {
  show([input('first', 'second'), input('second', 'third')], []);
  expect(screen.getByText(/Output 1 · Spent again/)).toBeTruthy();
  expect(screen.getAllByText(/Receiving/)).toHaveLength(1);
});

it("lists what isn't certain to go anywhere", () => {
  const warning = /^If you approve this, you could lose the following/;
  show([input('own', 'change')], []);
  expect(screen.queryByText(warning)).toBeNull();
  cleanup();

  const asset = { assetId: 'a1', ticker: 'TKN', kind: 'token', precision: 3 };
  const nft = { assetId: 'n1', name: 'Art', kind: 'nft', precision: 3 };
  show(
    [],
    [],
    [
      { asset: xch, amount: 7 },
      { asset, amount: 600 },
      { asset: nft, amount: 1 },
    ],
    [{ coinId: 'odd', amount: 7 }],
  );
  expect(screen.getByText(/worth more than the TXCH shown/)).toBeTruthy();
  expect(screen.getByText(warning)).toBeTruthy();
  expect(screen.getAllByText('TXCH')).toHaveLength(2);
  expect(screen.getAllByText('0.000000000007')).toHaveLength(2);
  expect(screen.getByText('CAT TKN')).toBeTruthy();
  expect(screen.getByText('0.6')).toBeTruthy();
  expect(screen.getByText('NFT Art')).toBeTruthy();
  expect(screen.getByText('1')).toBeTruthy();
  expect(screen.getByText('a1')).toBeTruthy();
});

it("warns that a coin it can't identify could be worth more", () => {
  const warning = /^Sage can't identify the following/;
  show([input('own', 'change')], []);
  expect(screen.queryByText(warning)).toBeNull();
  expect(screen.queryByText(/Unidentified/)).toBeNull();
  cleanup();

  const inputs = [input('own', 'change'), input('odd', 'gone')];
  show(inputs, [], [], [{ coinId: 'odd', amount: 3 }]);
  expect(screen.getByText(warning)).toBeTruthy();
  expect(screen.getByText(warning).textContent).toMatch(
    /worth more than the TXCH shown/,
  );
  expect(screen.getByText('0.000000000003')).toBeTruthy();
  expect(screen.getByText(/Input 1 · TXCH/)).toBeTruthy();
  expect(screen.getByText(/Input 2 · Unidentified/)).toBeTruthy();
  expect(screen.queryByText('Unidentified coins')).toBeNull();
  cleanup();

  // What's known about it is still shown.
  const asset = { assetId: 'a1', ticker: 'TKN', kind: 'token' };
  show(
    [{ ...input('odd', 'gone'), asset }],
    [],
    [],
    [{ coinId: 'odd', amount: 3 }],
  );
  expect(screen.getByText(warning)).toBeTruthy();
  expect(screen.getByText(/Input 1 · CAT TKN/)).toBeTruthy();
  cleanup();

  // Some of them have to be scrolled to.
  const many = [1, 2, 3, 4].map((amount) => ({ coinId: `${amount}`, amount }));
  show(inputs, [], [], many);
  expect(screen.getByText('Unidentified coins').nextSibling?.textContent).toBe(
    '4',
  );
});
