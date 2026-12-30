// @vitest-environment jsdom

import { useErrors } from '@/hooks/useErrors';
import { loadCatalog } from '@/i18n';
import { i18n } from '@lingui/core';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ErrorProvider } from './ErrorContext';

vi.mock('theme-o-rama', () => ({
  useTheme: () => ({ currentTheme: null }),
}));

const FALLBACK = 'Something went wrong, but no details were given.';

let addError: (error: unknown) => void;

function Capture() {
  addError = useErrors().addError;
  return null;
}

function report(error: unknown) {
  act(() => addError(error));
}

beforeEach(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
  render(
    <ErrorProvider>
      <Capture />
    </ErrorProvider>,
  );
});

afterEach(cleanup);

describe('ErrorProvider', () => {
  it('can dismiss a blank startup error before a locale is active', () => {
    const locale = vi.spyOn(i18n, 'locale', 'get').mockReturnValue('');
    try {
      report(undefined);
      expect(screen.getByText(FALLBACK)).toBeTruthy();
      fireEvent.click(screen.getByRole('button', { name: 'Close' }));
      expect(screen.queryByRole('dialog')).toBeNull();
    } finally {
      locale.mockRestore();
    }
  });

  it('translates the close button outside the app provider', async () => {
    await loadCatalog('es-MX');
    report('Error');
    expect(screen.getByRole('button', { name: 'Cerrar' })).toBeTruthy();
  });

  it('shows the reason and kind of a Sage error', () => {
    report({ kind: 'wallet', reason: 'Not enough funds' });

    expect(screen.getByRole('heading').textContent).toBe('Wallet Error');
    expect(screen.getByText('Not enough funds')).toBeTruthy();
  });

  it('shows the message of a JavaScript error', () => {
    report(new TypeError('Failed to fetch'));

    expect(screen.getByText('Failed to fetch')).toBeTruthy();
  });

  it('shows a string as is', () => {
    report('Command get_rpc_port not allowed by ACL');

    expect(
      screen.getByText('Command get_rpc_port not allowed by ACL'),
    ).toBeTruthy();
  });

  it.each([
    ['undefined', undefined],
    ['null', null],
    ['an object without details', {}],
    ['an empty string', ''],
    ['a blank string', '  '],
    ['a JavaScript error without a message', new Error()],
    ['a Sage error with an empty reason', { kind: 'internal', reason: '' }],
  ])('shows generic text for %s', (_, error) => {
    report(error);

    expect(screen.getByText(FALLBACK)).toBeTruthy();
  });

  it('keeps the kind of an error without a reason', () => {
    report({ kind: 'api' });

    expect(screen.getByRole('heading').textContent).toBe('API Error');
    expect(screen.getByText(FALLBACK)).toBeTruthy();
  });

  it.each(['unauthorized', 'cancelled'])('skips %s errors', (kind) => {
    report({ kind, reason: 'Skipped' });
    report({ kind });

    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('lists each recipient of a recipient error', () => {
    report({
      kind: 'recipient',
      reason: 'Some recipients are invalid',
      recipients: [
        { recipient: '@alice', kind: 'invalid', reason: 'Handle not found' },
        { recipient: 'xch1bad', kind: 'invalid', reason: 'Bad address' },
      ],
    });

    expect(screen.getByText('@alice')).toBeTruthy();
    expect(screen.getByText('Handle not found')).toBeTruthy();
    expect(screen.getByText('xch1bad')).toBeTruthy();
    expect(screen.getByText('Bad address')).toBeTruthy();
    expect(screen.queryByText('Some recipients are invalid')).toBeNull();
  });

  it.each([
    { recipients: 'invalid' },
    { recipients: [null] },
    { recipients: [{ recipient: ' ', reason: 'Bad address' }] },
    { recipients: [{ recipient: '@alice', reason: {} }] },
    { recipients: [{ recipient: '@alice', reason: '  ' }] },
  ])(
    'shows the reason when no recipient details are usable ($recipients)',
    ({ recipients }) => {
      report({ kind: 'recipient', reason: 'Check recipients', recipients });

      expect(screen.getByText('Check recipients')).toBeTruthy();
    },
  );

  it('keeps usable recipient details alongside malformed ones', () => {
    report({
      kind: 'recipient',
      recipients: [
        { recipient: {}, reason: 'Bad address' },
        { recipient: '@alice', kind: 'invalid', reason: 'Handle not found' },
      ],
    });

    expect(screen.getByText('@alice')).toBeTruthy();
    expect(screen.getByText('Handle not found')).toBeTruthy();
    expect(screen.queryByText('Bad address')).toBeNull();
  });

  it('shows queued errors one at a time', () => {
    report('First');
    report(new Error('Second'));

    expect(screen.getByText('First')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Ok' }));
    expect(screen.getByText('Second')).toBeTruthy();
  });
});
