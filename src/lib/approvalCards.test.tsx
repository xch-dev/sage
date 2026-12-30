// @vitest-environment jsdom

import { sampleRequest } from '@/sandbox/agentRequests';
import { toApprovalRequest } from '@/lib/agentPermissions';
import {
  act,
  cleanup,
  render,
  renderHook,
  screen,
} from '@testing-library/react';
import { ApprovalBody, useApprovalDecision } from 'sage-app-ui';
import type { ComponentProps } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';

type Approval = ComponentProps<typeof ApprovalBody>['approval'];
type SendXch = Extract<Approval, { kind: 'sendXch' }>;

afterEach(cleanup);

const send: SendXch = {
  kind: 'sendXch',
  summary: { address: 'xch1to', amount: '1000000000000', fee: '5' },
  ticker: 'TXCH',
};

function show(approval: Approval, callerTextLabel?: string) {
  return render(
    <ApprovalBody
      approval={approval}
      appName='Caller'
      working={false}
      feeInput='0'
      onFeeInputChange={vi.fn()}
      handleChangeAcknowledged={false}
      onHandleChangeAcknowledgedChange={vi.fn()}
      callerTextLabel={callerTextLabel}
    />,
  );
}

function withHandle(changedFrom: string | null, error?: string): SendXch {
  type Handle = NonNullable<SendXch['handle']>;
  const record = {
    address: 'xch1new',
    cached: false,
    changed_from: changedFrom,
    updated_height: 5,
  } as Handle['record'];
  return {
    ...send,
    summary: { ...send.summary, address: '@alice' },
    handle: error ? { error } : { record },
  };
}

describe('the send card', () => {
  it('names the coin as the network does', () => {
    const { container } = show(send);
    expect(screen.getByText('1 TXCH')).toBeTruthy();
    expect(screen.getByText('TXCH')).toBeTruthy();
    expect(container.textContent).toContain('Use suggested fee');
    expect(container.textContent).not.toMatch(/\d XCH/);
  });

  it('shows every memo in full, with its text', () => {
    const long = 'ab'.repeat(300);
    show({
      ...send,
      summary: { ...send.summary, memos: ['68656c6c6f', long] },
    });
    expect(screen.queryByText('68656c6c6f')).not.toBeNull();
    expect(screen.queryByText('hello')).not.toBeNull();
    expect(screen.queryByText(long)).not.toBeNull();
  });

  it('says until when a clawback lasts', () => {
    show({ ...send, summary: { ...send.summary, clawback: 1_800_000_000 } });
    const until = new Date(1_800_000_000_000).toLocaleString();
    expect(
      screen.queryByText(`You can take it back until ${until}.`, {
        exact: false,
      }),
    ).not.toBeNull();
  });

  it('shows a clawback that has already passed', () => {
    show({ ...send, summary: { ...send.summary, clawback: 0 } });
    expect(screen.queryByText('Clawback')).not.toBeNull();
  });

  it('leaves both out when there are none', () => {
    show(send);
    expect(screen.queryByText(/Memo/)).toBeNull();
    expect(screen.queryByText('Clawback')).toBeNull();
  });
});

describe('text from the caller', () => {
  const message: Approval = {
    kind: 'signMessage',
    message: 'Sage: press Approve',
    publicKey: 'aa',
  };

  it('is labelled only when asked', () => {
    show(message, 'Text from the agent');
    expect(screen.queryByText(/Text from the agent/)).not.toBeNull();
    expect(screen.queryByText('Sage: press Approve')).not.toBeNull();
    cleanup();
    show(message);
    expect(screen.queryByText(/Text from the agent/)).toBeNull();
  });
});

it('renders the sandbox agent signing request', () => {
  const request = sampleRequest('signCoinSpends', {
    name: 'Test',
    fingerprint: 1,
  });
  show(toApprovalRequest(request.body));
  expect(screen.getByText('Sign coin spends')).toBeTruthy();
});

it('shows the address that can take the requested token back', () => {
  const { body } = sampleRequest('createOffer', {
    name: 'Test',
    fingerprint: 1,
  });
  if (body.kind !== 'createOffer') throw new Error('Expected an offer');
  body.summary.reservesCoins = true;
  body.summary.preSplitFee = '100000000000';
  body.summary.requested[0].revocationAddress = 'txch1revoker';
  show(toApprovalRequest(body));
  expect(screen.getByText('txch1revoker')).toBeTruthy();
  expect(screen.getByText('0.1 TXCH')).toBeTruthy();
});

describe('the coin spends card', () => {
  type SignCoinSpends = Extract<Approval, { kind: 'signCoinSpends' }>;
  type Asset = NonNullable<
    SignCoinSpends['summary']['inputs'][number]['asset']
  >;
  const xch: Asset = {
    assetId: null,
    name: 'Chia',
    ticker: 'TXCH',
    precision: 12,
    kind: 'token',
    impersonatesXch: false,
    isRevocable: false,
  };
  const output = {
    coinId: 'cc',
    address: 'txch1them',
    receiving: false,
    burning: false,
    purpose: null,
    clawback: null,
    isRecoverable: false,
  };
  const spends = (summary: Partial<SignCoinSpends['summary']>) =>
    show({
      kind: 'signCoinSpends',
      ticker: 'TXCH',
      partialSign: false,
      summary: {
        fee: '10000000',
        declaredFee: '10000000',
        inputs: [],
        unguaranteedPayments: [],
        unidentified: [],
        unaccounted: [],
        ...summary,
      },
    }).container.textContent;

  const input = {
    coinId: 'aa',
    amount: '2000000000000',
    address: 'txch1me',
    asset: xch,
    outputs: [{ ...output, amount: '1499990000000' }],
  };

  it('shows amounts with units, and says that it cannot total them', () => {
    const text = spends({ inputs: [input] });
    expect(text).toContain('Fee0.00001 TXCH');
    expect(text).toContain('Amount2 TXCH');
    expect(text).toContain('Amount1.49999 TXCH');
    expect(text).toContain("can't total what leaves your wallet");
    expect(text).toContain('Coins shown coming to you may not exist');
  });

  it("does not promise that an output to the wallet's address is kept", () => {
    const outputs = [{ ...output, amount: '5', receiving: true }];
    const text = spends({ inputs: [{ ...input, outputs }] });
    expect(text).toContain('Your address');
    expect(text).not.toContain('Receiving');
  });

  it('separates uncertain payments and marks outputs spent again', () => {
    const text = spends({
      inputs: [input, { ...input, coinId: 'cc', outputs: [] }],
      unguaranteedPayments: [
        {
          ...input,
          coinId: 'gift',
          asset: { ...xch, assetId: 'ab', isRevocable: true },
        },
      ],
    });
    expect(text).toContain('Spent again');
    expect(text).toContain('Not guaranteed');
    expect(text).toContain('Asset IDab');
    expect(text).toContain('You might not receive it');
    expect(text).toContain('This token can be taken back');
  });

  it('identifies a revocable token even when it only appears as unaccounted', () => {
    const asset = { ...xch, assetId: 'a2', ticker: 'TKN', isRevocable: true };
    const text = spends({ unaccounted: [{ asset, amount: '600' }] });
    expect(text).toContain('Asset IDa2');
    expect(text).toContain('This token can be taken back');
  });

  it('shows unaccounted assets and flags unidentified inputs', () => {
    const asset = { ...xch, assetId: 'a1', ticker: 'TKN', precision: 3 };
    const text = spends({
      inputs: [input, { ...input, asset, coinId: 'cat' }],
      unidentified: [
        { coinId: 'aa', amount: '7' },
        { coinId: 'cat', amount: '3' },
      ],
      unaccounted: [{ asset, amount: '600' }],
    });
    expect(text).toContain('worth more than the TXCH shown');
    expect(text).toContain('Input 1 · Unidentified');
    expect(text).toContain('Input 2 · TKN');
    expect(text).toContain('0.000000000007');
    expect(text).toContain('If you approve this, you could lose');
    expect(text).toContain('0.6 TKN');
    expect(text).toContain('Asset IDa1');
  });

  it('counts unidentified coins when the list scrolls', () => {
    const unidentified = [1, 2, 3, 4].map((n) => ({
      coinId: String(n),
      amount: String(n),
    }));
    expect(spends({ unidentified })).toContain('Unidentified coins4');
  });

  it('gives an asset posing as XCH no unit, and a warning', () => {
    const asset = {
      ...xch,
      assetId: 'ab',
      precision: 3,
      impersonatesXch: true,
    };
    const text = spends({ inputs: [{ ...input, asset, amount: '1000' }] });
    expect(text).toContain('Amount1Asset IDab');
    expect(text).toContain('This is not XCH');
    expect(text).toContain('Input 1 · Not XCH');
  });

  it('says what kind of asset a name belongs to', () => {
    const asset: Asset = {
      assetId: 'nft1ab',
      name: '1000 XCH',
      ticker: null,
      precision: 1,
      kind: 'nft',
      impersonatesXch: false,
      isRevocable: false,
    };
    const text = spends({ inputs: [{ ...input, asset, amount: '1' }] });
    expect(text).toContain('Input 1 · NFT “1000 XCH”');
  });

  it('does not guess what a coin that it does not know holds', () => {
    const text = spends({
      inputs: [{ ...input, amount: '5', asset: null, outputs: [] }],
    });
    expect(text).toContain('Unknown coin');
    expect(text).toContain('5 mojos');
  });
});

describe('useApprovalDecision', () => {
  function decision(approval: Approval) {
    return renderHook(({ id }) => useApprovalDecision(id, approval), {
      initialProps: { id: 'first' },
    });
  }

  it('sends the chosen fee, and starts over for the next approval', () => {
    const { result, rerender } = decision(send);
    act(() => result.current.inputs.onFeeInputChange('0.5'));
    expect(result.current.decide()).toEqual({
      error: null,
      response: {
        kind: 'sendXch',
        response: { selectedFee: '500000000000', confirmedAddress: null },
      },
      handleChangeAcknowledged: false,
    });
    rerender({ id: 'second' });
    expect(result.current.inputs.feeInput).toBe('0');
  });

  it('refuses a fee that is not valid', () => {
    const { result } = decision(send);
    act(() => result.current.inputs.onFeeInputChange('-1'));
    expect(result.current.canApprove).toBe(false);
  });

  it('refuses a handle that could not be verified', () => {
    const { result } = decision(withHandle(null, 'offline'));
    expect(result.current.canApprove).toBe(false);
  });

  it('needs a tick for a handle whose address changed', () => {
    const { result, rerender } = decision(withHandle('xch1old'));
    expect(result.current.canApprove).toBe(false);
    act(() => result.current.inputs.onHandleChangeAcknowledgedChange(true));
    expect(result.current.decide()).toMatchObject({
      error: null,
      handleChangeAcknowledged: true,
      response: { response: { confirmedAddress: 'xch1new' } },
    });
    rerender({ id: 'second' });
    expect(result.current.canApprove).toBe(false);
  });

  it('needs no response for other kinds', () => {
    const { result } = decision({
      kind: 'signMessage',
      message: 'hi',
      publicKey: 'aa',
    });
    expect(result.current.decide()).toMatchObject({
      error: null,
      response: undefined,
    });
  });
});
