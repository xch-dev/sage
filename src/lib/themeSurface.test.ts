// @vitest-environment jsdom

import { afterEach, expect, it, vi } from 'vitest';
import { getReadableSurfaceColor } from './themeSurface';

afterEach(() => {
  vi.restoreAllMocks();
  document.documentElement.removeAttribute('style');
});

it('keeps the swipe action hidden behind an opaque peer row', () => {
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
  const style = document.documentElement.style;
  style.setProperty('--foreground', '#fff');
  style.setProperty('--secondary', 'rgba(0, 0, 0, 0.95)');
  style.setProperty('--popover', '#123456');
  expect(getReadableSurfaceColor()).toBe('#123456');
});
