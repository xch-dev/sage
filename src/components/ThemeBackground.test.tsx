// @vitest-environment jsdom

import { act, cleanup, render, waitFor } from '@testing-library/react';
import { useTheme } from 'theme-o-rama';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { loadBackgroundImage } from '@/lib/themeBackground';
import { ThemeBackground } from './ThemeBackground';

vi.mock('theme-o-rama', () => ({ useTheme: vi.fn() }));
vi.mock('@/lib/themeBackground', () => ({
  getLoadedBackgroundImage: () => undefined,
  loadBackgroundImage: vi.fn(),
}));

const host = vi.hoisted(() => ({
  onFocusChanged: undefined as
    ((event: { payload: boolean }) => void) | undefined,
}));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    onFocusChanged: async (handler: typeof host.onFocusChanged) => {
      host.onFocusChanged = handler;
      return () => undefined;
    },
  }),
}));

const GIF = 'https://example.com/wizard.gif';
const STILL = 'blob:still';

let focused = true;
let reducedMotion = false;

function setFocus(value: boolean) {
  focused = value;
  act(() => {
    window.dispatchEvent(new Event(value ? 'focus' : 'blur'));
  });
}

function setWindowFocus(value: boolean) {
  act(() => host.onFocusChanged?.({ payload: value }));
}

function useThemeWith(theme: object) {
  vi.mocked(useTheme).mockReturnValue({
    currentTheme: theme,
  } as ReturnType<typeof useTheme>);
}

function shownImage() {
  const layer = document.querySelector<HTMLElement>('.theme-background');
  return layer?.style.backgroundImage;
}

beforeEach(() => {
  focused = true;
  reducedMotion = false;
  vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
  vi.stubGlobal('matchMedia', () => ({
    matches: reducedMotion,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }));
  vi.mocked(loadBackgroundImage).mockResolvedValue({
    animated: true,
    still: STILL,
  });
  useThemeWith({ backgroundImage: GIF });
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('moves only while the user is in Sage', async () => {
  render(<ThemeBackground />);
  expect(shownImage()).toContain(GIF);

  setFocus(false);
  await waitFor(() => expect(shownImage()).toContain(STILL));

  setFocus(true);
  expect(shownImage()).toContain(GIF);
});

it('moves when the window has the focus but the page does not', async () => {
  focused = false;
  render(<ThemeBackground />);
  await waitFor(() => expect(shownImage()).toContain(STILL));

  setWindowFocus(true);
  expect(shownImage()).toContain(GIF);

  setWindowFocus(false);
  expect(shownImage()).toContain(STILL);
});

it.each(['the setting', 'the system'])(
  'never shows the animation when %s turns it off',
  async (source) => {
    if (source === 'the system') reducedMotion = true;
    else localStorage.setItem('animated-backgrounds', 'false');

    render(<ThemeBackground />);
    expect(shownImage()).toBe('');
    await waitFor(() => expect(shownImage()).toContain(STILL));
  },
);

it('draws nothing for a theme without an image', () => {
  useThemeWith({});
  render(<ThemeBackground />);
  expect(document.querySelector('.theme-background')).toBeNull();
});
