// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { TransactionOptions } from './TransactionOptions';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

it('submits a search once while the router is still applying the change', () => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
  vi.useFakeTimers();
  const change = vi.fn();
  const onExport = vi.fn();
  const options = (search: string) => (
    <TransactionOptions
      params={{
        page: 2,
        pageSize: 10,
        ascending: false,
        summarized: true,
        search,
      }}
      onParamsChange={(params) => change(params)}
      renderPagination={() => null}
      onExport={onExport}
    />
  );

  const { rerender } = render(options(''));
  const button = screen.getByRole('button', { name: 'Export transactions' });
  expect(button).toHaveProperty('disabled', false);
  fireEvent.change(screen.getByRole('textbox'), { target: { value: '42' } });
  act(() => vi.advanceTimersByTime(400));

  // The parent can re-render before the URL changes.
  rerender(options(''));
  expect(button).toHaveProperty('disabled', true);
  fireEvent.click(button);
  expect(onExport).not.toHaveBeenCalled();
  expect(change).toHaveBeenCalledTimes(1);
  expect(change).toHaveBeenCalledWith({ search: '42', page: 1 });

  // Clear even before the first navigation is reflected in the URL.
  fireEvent.click(screen.getByLabelText('Clear search'));
  act(() => vi.advanceTimersByTime(400));
  expect(change).toHaveBeenCalledTimes(2);
  expect(change).toHaveBeenLastCalledWith({ search: '', page: 1 });
  rerender(options('42'));
  expect(screen.getByRole('textbox')).toHaveProperty('value', '');
  expect(button).toHaveProperty('disabled', true);
  rerender(options(''));
  expect(button).toHaveProperty('disabled', false);
  expect(change).toHaveBeenCalledTimes(2);

  // The reverse also matters: re-entering a filter while its clear is pending.
  rerender(options('42'));
  fireEvent.click(screen.getByLabelText('Clear search'));
  act(() => vi.advanceTimersByTime(400));
  fireEvent.change(screen.getByRole('textbox'), { target: { value: '42' } });
  act(() => vi.advanceTimersByTime(400));
  rerender(options(''));
  expect(screen.getByRole('textbox')).toHaveProperty('value', '42');
  expect(change).toHaveBeenCalledTimes(4);
  expect(change).toHaveBeenLastCalledWith({ search: '42', page: 1 });
});
