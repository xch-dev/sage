// @vitest-environment jsdom

import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useOfferExpired } from './useOfferExpired';

const start = 1_800_000_000_000;

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(start);
});

afterEach(() => {
  vi.useRealTimers();
});

describe('useOfferExpired', () => {
  it('turns expired at the second of the deadline', () => {
    const { result } = renderHook(() => useOfferExpired(start / 1000 + 90));
    expect(result.current).toBe(false);

    act(() => vi.advanceTimersByTime(89_999));
    expect(result.current).toBe(false);

    act(() => vi.advanceTimersByTime(1));
    expect(result.current).toBe(true);
  });

  it('is expired right away for a past deadline', () => {
    const { result } = renderHook(() => useOfferExpired(start / 1000));
    expect(result.current).toBe(true);
  });

  it('never expires without a deadline', () => {
    const { result } = renderHook(() => useOfferExpired(null));

    act(() => vi.advanceTimersByTime(365 * 24 * 60 * 60 * 1000));
    expect(result.current).toBe(false);
  });

  it('waits for a deadline further off than a timer can', () => {
    const days = 30;
    const { result } = renderHook(() =>
      useOfferExpired(start / 1000 + days * 24 * 60 * 60),
    );

    act(() => vi.advanceTimersByTime(days * 24 * 60 * 60 * 1000 - 1000));
    expect(result.current).toBe(false);

    act(() => vi.advanceTimersByTime(1000));
    expect(result.current).toBe(true);
  });

  it('follows a new deadline', () => {
    const { result, rerender } = renderHook(
      ({ timestamp }) => useOfferExpired(timestamp),
      { initialProps: { timestamp: start / 1000 - 1 } },
    );
    expect(result.current).toBe(true);

    rerender({ timestamp: start / 1000 + 10 });
    expect(result.current).toBe(false);
  });
});
