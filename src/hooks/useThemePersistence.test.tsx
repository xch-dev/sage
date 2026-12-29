// @vitest-environment jsdom

import { commands, GetSelectedThemeResponse } from '@/bindings';
import { getStoredTheme, storeTheme } from '@/lib/themeStorage';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { ReactNode } from 'react';
import { ThemeProvider, useTheme } from 'theme-o-rama';
import { afterEach, expect, it, vi } from 'vitest';
import { useThemePersistence } from './useThemePersistence';

vi.mock('@/bindings', () => ({
  commands: {
    getSelectedTheme: vi.fn(),
    setSelectedTheme: vi.fn(async () => ({})),
  },
}));

function wrapper({ children }: { children: ReactNode }) {
  return (
    <ThemeProvider defaultTheme='light' onThemeChange={storeTheme}>
      {children}
    </ThemeProvider>
  );
}

function usePersistedTheme() {
  useThemePersistence();
  return useTheme();
}

afterEach(() => {
  cleanup();
  localStorage.clear();
  vi.clearAllMocks();
});

it('restores the configured theme after local storage is lost', async () => {
  vi.mocked(commands.getSelectedTheme).mockResolvedValue({ theme: 'dark' });
  const { result } = renderHook(usePersistedTheme, { wrapper });
  await waitFor(() => expect(result.current.currentTheme?.name).toBe('dark'));
  expect(getStoredTheme()).toBe('dark');
  expect(commands.setSelectedTheme).not.toHaveBeenCalled();
});

it.each([
  { selected: 'dark', saved: 'light' },
  { selected: 'light', saved: 'dark' },
])(
  'keeps $selected when the saved $saved theme arrives later',
  async ({ selected, saved }) => {
    let resolve!: (response: GetSelectedThemeResponse) => void;
    const pending = new Promise<GetSelectedThemeResponse>((done) => {
      resolve = done;
    });
    vi.mocked(commands.getSelectedTheme).mockReturnValue(pending);
    const { result } = renderHook(usePersistedTheme, { wrapper });
    await waitFor(() =>
      expect(commands.getSelectedTheme).toHaveBeenCalledOnce(),
    );

    await act(async () => result.current.setTheme(selected));
    expect(getStoredTheme()).toBe(selected);
    await act(async () => resolve({ theme: saved }));

    expect(result.current.currentTheme?.name).toBe(selected);
    expect(getStoredTheme()).toBe(selected);
    expect(commands.setSelectedTheme).toHaveBeenCalledExactlyOnceWith({
      theme: selected,
    });
  },
);
