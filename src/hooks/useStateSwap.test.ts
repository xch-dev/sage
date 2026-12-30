// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeAll, describe, expect, it, vi } from 'vitest';

const CAT = 'ab12'.repeat(16);
const NAMELESS = 'cd34'.repeat(16);
const NO_TICKER = 'ab34'.repeat(16);

vi.mock('@/bindings', () => ({
  commands: {
    getToken: vi.fn(({ asset_id }: { asset_id: string | null }) =>
      Promise.resolve({
        token:
          asset_id === null
            ? { asset_id: null, ticker: 'XCH', name: 'Chia' }
            : asset_id === CAT
              ? { asset_id: CAT, ticker: 'USDC', name: null }
              : asset_id === NO_TICKER
                ? { asset_id: NO_TICKER, ticker: '', name: 'Dollar' }
                : asset_id === NAMELESS
                  ? { asset_id: NAMELESS, ticker: null, name: null }
                  : null,
      }),
    ),
  },
  events: { syncEvent: { listen: vi.fn(() => Promise.resolve(vi.fn())) } },
}));

import { commands } from '@/bindings';
import { OfferState } from '@/state';
import { useStateSwap } from './useStateSwap';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

function swapState(offered: string | null, requested: string | null) {
  const assets = (asset_id: string | null, amount: string) => ({
    tokens: [{ asset_id, amount }],
    nfts: [],
    options: [],
  });
  return {
    offered: assets(offered, '28'),
    requested: assets(requested, '33.6'),
  } satisfies Pick<OfferState, 'offered' | 'requested'>;
}

describe('useStateSwap', () => {
  it('names the tokens by ticker', async () => {
    const { result } = renderHook(() => useStateSwap(swapState(CAT, null)));

    await waitFor(() => expect(result.current.offeredUnit).toBe('USDC'));
    expect(result.current.requestedUnit).toBe('XCH');
    expect(result.current.swap?.requested.amount.toString()).toBe('33.6');
  });

  it('names a token with an empty ticker by its name', async () => {
    const { result } = renderHook(() =>
      useStateSwap(swapState(NO_TICKER, null)),
    );
    await waitFor(() => expect(result.current.offeredUnit).toBe('Dollar'));
  });

  it('falls back to a shortened asset ID for a token without a name', async () => {
    const unknown = 'ef56'.repeat(16);
    vi.mocked(commands.getToken).mockClear();
    const { result } = renderHook(() =>
      useStateSwap(swapState(NAMELESS, unknown)),
    );

    // Wait for both lookups to answer: one token is nameless, the other unknown.
    await waitFor(() => expect(commands.getToken).toHaveBeenCalledTimes(2));
    await act(async () => {
      await Promise.all(
        vi.mocked(commands.getToken).mock.results.map((r) => r.value),
      );
    });
    expect(result.current.offeredUnit).toBe('cd34...cd34');
    expect(result.current.requestedUnit).toBe('ef56...ef56');
  });

  it('names XCH from the wallet while its token is loading', () => {
    const { result } = renderHook(() => useStateSwap(swapState(null, CAT)));
    expect(result.current.offeredUnit).toBe('XCH');
  });
});
