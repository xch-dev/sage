// @vitest-environment jsdom

import { cleanup, render, screen } from '@testing-library/react';
import type { ComponentProps } from 'react';
import { afterEach, expect, it } from 'vitest';
import { SignCoinSpendsApprovalCard } from './SignCoinSpendsApprovalCard';

type Approval = ComponentProps<typeof SignCoinSpendsApprovalCard>['approval'];

const notGuaranteed =
  "This payment isn't guaranteed. You might not receive it, even after you sign.";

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
    asset: null,
    outputs: [output],
  };
}

function show(inputs: unknown[], unguaranteedPayments: unknown[]) {
  const summary = { fee: 0, declaredFee: 0, inputs, unguaranteedPayments };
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
