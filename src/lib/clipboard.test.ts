import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

let clipboard = '';

vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({
  readText: vi.fn(async () => clipboard),
  writeText: vi.fn(async (text: string) => {
    clipboard = text;
  }),
}));

import { copySensitiveText, SENSITIVE_CLIPBOARD_TIMEOUT_MS } from './clipboard';

describe('copySensitiveText', () => {
  beforeEach(() => {
    clipboard = '';
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('clears the text from the clipboard after the timeout', async () => {
    await copySensitiveText('secret words');
    expect(clipboard).toBe('secret words');

    await vi.advanceTimersByTimeAsync(SENSITIVE_CLIPBOARD_TIMEOUT_MS - 1);
    expect(clipboard).toBe('secret words');

    await vi.advanceTimersByTimeAsync(1);
    expect(clipboard).toBe('');
  });

  it('leaves something copied since then alone', async () => {
    await copySensitiveText('secret words');
    clipboard = 'an address';

    await vi.advanceTimersByTimeAsync(SENSITIVE_CLIPBOARD_TIMEOUT_MS);
    expect(clipboard).toBe('an address');
  });

  it('restarts the timer when copied again', async () => {
    await copySensitiveText('secret words');
    await vi.advanceTimersByTimeAsync(SENSITIVE_CLIPBOARD_TIMEOUT_MS / 2);
    await copySensitiveText('secret words');

    await vi.advanceTimersByTimeAsync(SENSITIVE_CLIPBOARD_TIMEOUT_MS / 2);
    expect(clipboard).toBe('secret words');

    await vi.advanceTimersByTimeAsync(SENSITIVE_CLIPBOARD_TIMEOUT_MS / 2);
    expect(clipboard).toBe('');
  });
});
