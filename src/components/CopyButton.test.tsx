// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Announcer } from './Announcer';
import { CopyButton, CopyTextButton } from './CopyButton';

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
  // The announcement outlives the button.
  vi.runAllTimers();
  vi.useRealTimers();
});

const press = async () => {
  fireEvent.click(screen.getByRole('button'));
  await act(async () => undefined);
};
const announced = () => document.querySelector('[aria-live]')?.textContent;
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

it('only says it copied the value that it copied', async () => {
  const { rerender } = render(<CopyButton value='abc' />);
  await press();
  expect(label()).toBe('Copied');

  rerender(<CopyButton value='def' />);
  expect(label()).toBe('Copy def');
});

it("stops saying it copied when copying again doesn't work", async () => {
  render(<CopyButton value='abc' />);
  await press();
  writeText.mockRejectedValue(new Error('No clipboard'));
  await press();
  expect(label()).toBe('Copy abc');
});

it.each([
  ['an icon', <CopyButton key='icon' value='abc' />],
  [
    'words',
    <CopyTextButton key='words' value='abc'>
      Copy
    </CopyTextButton>,
  ],
])('tells screen readers that a button with %s copied', async (_, button) => {
  render(
    <I18nProvider i18n={i18n}>
      {button}
      <Announcer />
    </I18nProvider>,
  );
  expect(announced()).toBe('');
  await press();
  expect(announced()).toBe('Copied');

  // Pressing it again says so again.
  const said = document.querySelector('[aria-live] span');
  await press();
  expect(announced()).toBe('Copied');
  expect(document.querySelector('[aria-live] span')).not.toBe(said);

  act(() => vi.advanceTimersByTime(2000));
  expect(announced()).toBe('');
});
