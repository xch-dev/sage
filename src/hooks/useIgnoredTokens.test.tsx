// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

interface Payload {
  type: string;
  asset_id?: string;
  was_held?: boolean;
}

const mocks = vi.hoisted(() => ({
  getToken: vi.fn(),
  warn: vi.fn(),
  emit: (_payload: Payload): void => undefined,
}));

vi.mock('../bindings', () => ({
  commands: { getToken: mocks.getToken },
  events: {
    syncEvent: {
      listen: (handler: (event: { payload: Payload }) => void) => {
        mocks.emit = (payload) => handler({ payload });
        return Promise.resolve(() => undefined);
      },
    },
  },
}));

vi.mock('react-toastify', () => ({ toast: { warn: mocks.warn } }));

import { useIgnoredTokens } from './useIgnoredTokens';

it('keeps the first sync warning until the initial catalog is active', async () => {
  const locale = vi.spyOn(i18n, 'locale', 'get').mockReturnValue('');
  try {
    mocks.getToken.mockResolvedValue({ token: { ticker: 'EARLY' } });
    renderHook(() => useIgnoredTokens());
    await mocks.emit({
      type: 'revocable_token_ignored',
      asset_id: '01',
      was_held: false,
    });
    expect(mocks.warn).not.toHaveBeenCalled();
    locale.mockRestore();
    i18n.loadAndActivate({ locale: 'en', messages: {} });
    expect(mocks.warn).toHaveBeenCalledOnce();
    expect(mocks.warn.mock.calls[0][0]).toContain('You were sent EARLY');
  } finally {
    locale.mockRestore();
    cleanup();
  }
});

describe('useIgnoredTokens', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    i18n.loadAndActivate({ locale: 'en', messages: {} });
    renderHook(() => useIgnoredTokens());
  });

  afterEach(cleanup);

  it('says that a received token is not kept', async () => {
    mocks.getToken.mockResolvedValue({ token: { ticker: 'TEST' } });
    mocks.emit({
      type: 'revocable_token_ignored',
      asset_id: 'aa',
      was_held: false,
    });

    await waitFor(() => expect(mocks.warn).toHaveBeenCalledOnce());
    expect(mocks.warn.mock.calls[0][0]).toContain('You were sent TEST');
    expect(mocks.warn.mock.calls[0][1]).toMatchObject({ autoClose: false });
  });

  it('says that the tokens from before are not kept, even without a name', async () => {
    mocks.getToken.mockRejectedValue(new Error('not found'));
    mocks.emit({
      type: 'revocable_token_ignored',
      asset_id: 'abcdef0123456789',
      was_held: true,
    });

    await waitFor(() => expect(mocks.warn).toHaveBeenCalledOnce());
    expect(mocks.warn.mock.calls[0][0]).toContain('The abcdef01... you had');
  });

  it('ignores other events', () => {
    mocks.emit({ type: 'cat_info' });
    expect(mocks.getToken).not.toHaveBeenCalled();
  });
});
