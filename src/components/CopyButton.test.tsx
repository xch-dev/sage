// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { CopyButton } from './CopyButton';

const { writeText, addError } = vi.hoisted(() => ({
  writeText: vi.fn(),
  addError: vi.fn(),
}));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

beforeEach(() => {
  vi.useFakeTimers();
  vi.resetAllMocks();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const press = async () => {
  fireEvent.click(screen.getByRole('button'));
  await act(async () => undefined);
};
const label = () => screen.getByRole('button').getAttribute('aria-label');

it('says it copied for two seconds after the last press', async () => {
  render(<CopyButton value='abc' aria-label='Copy address' />);
  expect(label()).toBe('Copy address');

  await press();
  expect(writeText).toHaveBeenCalledWith('abc');
  expect(label()).toBe('Copied');

  act(() => vi.advanceTimersByTime(1500));
  await press();
  act(() => vi.advanceTimersByTime(1500));
  expect(label()).toBe('Copied');

  act(() => vi.advanceTimersByTime(500));
  expect(label()).toBe('Copy address');
});

it("shows the error when it can't copy", async () => {
  writeText.mockRejectedValue(new Error('No clipboard'));
  render(<CopyButton value='abc' />);

  await press();
  expect(addError).toHaveBeenCalledOnce();
  expect(label()).toBe('Copy abc');
});
