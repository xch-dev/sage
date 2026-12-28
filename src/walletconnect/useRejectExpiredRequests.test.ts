// @vitest-environment jsdom

import { act, cleanup, renderHook } from '@testing-library/react';
import { useRef, useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  QueuedRequest,
  useRejectExpiredRequests,
} from './useRejectExpiredRequests';

const NOW = 1_900_000_000;

function request(id: number, method: string, params: unknown): QueuedRequest {
  return { id, topic: 'topic', params: { request: { method, params } } };
}

function renderQueue(initial: QueuedRequest[], answering: number[] = []) {
  const respond = vi.fn(() => Promise.resolve());

  const hook = renderHook(() => {
    const [queue, setQueue] = useState(initial);
    const answeringRef = useRef(new Set(answering));
    useRejectExpiredRequests(queue, setQueue, { respond }, answeringRef);
    return { queue, setQueue };
  });

  const ids = () => hook.result.current.queue.map((r) => r.id);
  return { hook, respond, ids };
}

const expiredError = {
  code: 4001,
  message: 'The offer expired before it was approved',
  data: JSON.stringify({ code: 'expired' }),
};

describe('useRejectExpiredRequests', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW * 1000);
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it('rejects an offer that expires behind another prompt', () => {
    // Two prompts arrive together: a message to sign, and an offer that
    // expires in a minute. Both can be approved when they arrive.
    const { hook, respond, ids } = renderQueue([
      request(1, 'chip0002_signMessage', { message: 'hi' }),
      request(2, 'chia_createOffer', { expiresAt: NOW + 60 }),
      request(3, 'chia_createPartialOffer', { expiresAt: NOW + 600 }),
    ]);
    expect(ids()).toEqual([1, 2, 3]);
    expect(respond).not.toHaveBeenCalled();

    // The user spends two minutes on the first prompt, then approves it.
    act(() => vi.advanceTimersByTime(2 * 60 * 1000));
    expect(respond).not.toHaveBeenCalled();
    act(() =>
      hook.result.current.setQueue((queue) => queue.filter((r) => r.id !== 1)),
    );

    // The expired offer is answered and dropped, and the next one is shown.
    expect(ids()).toEqual([3]);
    expect(respond).toHaveBeenCalledTimes(1);
    expect(respond).toHaveBeenCalledWith({
      topic: 'topic',
      response: { id: 2, jsonrpc: '2.0', error: expiredError },
    });
  });

  it('leaves alone a request the user is answering', () => {
    vi.setSystemTime((NOW + 120) * 1000);

    const { respond, ids } = renderQueue(
      [
        request(1, 'chia_createOffer', { expiresAt: NOW + 60 }),
        request(2, 'chia_createOffer', { expiresAt: NOW + 60 }),
      ],
      [1],
    );

    expect(ids()).toEqual([1]);
    expect(respond).toHaveBeenCalledTimes(1);
    expect(respond).toHaveBeenCalledWith(
      expect.objectContaining({ response: expect.objectContaining({ id: 2 }) }),
    );
  });

  it('keeps expired requests queued without a client to answer them', () => {
    vi.setSystemTime((NOW + 120) * 1000);
    const queue = [request(1, 'chia_createOffer', { expiresAt: NOW + 60 })];

    const { result } = renderHook(() => {
      const [pending, setPending] = useState(queue);
      useRejectExpiredRequests(
        pending,
        setPending,
        null,
        useRef(new Set<number>()),
      );
      return pending;
    });

    expect(result.current).toEqual(queue);
  });
});
