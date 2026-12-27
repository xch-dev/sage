// @vitest-environment jsdom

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
    const region = screen.getByRole('region', {
      name: 'Message, Text from the agent',
    });
    expect(region.textContent).toBe(message.message);
    cleanup();
    show(message);
    expect(screen.queryByText(/Text from the agent/)).toBeNull();
    // Apps show it whole, as they always have.
    expect(screen.queryByRole('region')).toBeNull();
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
