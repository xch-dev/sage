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
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const DEFAULT_URL = 'http://localhost:4000';
const INVALID = 'Invalid Splash node URL: it must start with http://';

const commands = vi.hoisted(() => ({
  networkConfig: vi.fn(),
  setSplashNodeUrl: vi.fn(),
}));

vi.mock('../../bindings', () => ({ commands }));
vi.mock('@/state', () => ({ clearState: vi.fn(), fetchState: vi.fn() }));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: vi.fn() }));
vi.mock('@tauri-apps/plugin-opener', () => ({ openUrl: vi.fn() }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
const errors = vi.hoisted(() => ({ addError: vi.fn() }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => errors }));

import { SplashSettings } from './NetworkSettings';

i18n.loadAndActivate({ locale: 'en', messages: {} });

async function renderSettings() {
  render(
    <I18nProvider i18n={i18n}>
      <SplashSettings />
    </I18nProvider>,
  );
  await screen.findByDisplayValue(DEFAULT_URL);
}

function field() {
  return screen.getByLabelText<HTMLInputElement>('Splash Node URL', {
    selector: 'input',
  });
}

async function enter(url: string) {
  fireEvent.change(field(), { target: { value: url } });
  await act(async () => {
    fireEvent.blur(field());
  });
}

beforeEach(() => {
  commands.networkConfig.mockResolvedValue({ splash_node_url: DEFAULT_URL });
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

describe('SplashSettings', () => {
  it('saves an edited URL and shows it as it was saved', async () => {
    commands.setSplashNodeUrl.mockResolvedValue({ url: 'http://node:4000' });
    await renderSettings();
    await enter('http://NODE:4000/');

    expect(commands.setSplashNodeUrl.mock.calls).toEqual([
      [{ url: 'http://NODE:4000/' }],
    ]);
    expect(field().value).toBe('http://node:4000');
  });

  it('does not save an unchanged URL', async () => {
    await renderSettings();
    await enter(DEFAULT_URL);

    expect(commands.setSplashNodeUrl).not.toHaveBeenCalled();
  });

  it('keeps an invalid URL to be corrected, and resets it', async () => {
    commands.setSplashNodeUrl.mockRejectedValueOnce({
      kind: 'api',
      reason: INVALID,
    });
    await renderSettings();
    await enter('node:4000');

    expect(screen.getByRole('alert').textContent).toBe(INVALID);
    expect(field().value).toBe('node:4000');

    commands.setSplashNodeUrl.mockResolvedValueOnce({ url: DEFAULT_URL });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Reset' }));
    });

    expect(commands.setSplashNodeUrl).toHaveBeenLastCalledWith({ url: null });
    expect(field().value).toBe(DEFAULT_URL);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('forgets an invalid URL that was changed back', async () => {
    commands.setSplashNodeUrl.mockRejectedValueOnce({
      kind: 'api',
      reason: INVALID,
    });
    await renderSettings();
    await enter('node:4000');
    await enter(DEFAULT_URL);

    expect(screen.queryByRole('alert')).toBeNull();
    expect(commands.setSplashNodeUrl).toHaveBeenCalledTimes(1);
  });

  it('removes the error as soon as the URL is corrected', async () => {
    commands.setSplashNodeUrl.mockRejectedValueOnce({
      kind: 'api',
      reason: INVALID,
    });
    await renderSettings();
    await enter('node:4000');
    expect(screen.getByRole('alert')).toBeDefined();

    commands.setSplashNodeUrl.mockReturnValueOnce(new Promise(() => undefined));
    await enter('http://node:4000');

    expect(screen.queryByRole('alert')).toBeNull();
    expect(field().getAttribute('aria-invalid')).toBe('false');
  });

  it('tries again to save a URL that could not be saved', async () => {
    commands.setSplashNodeUrl
      .mockRejectedValueOnce({ kind: 'internal', reason: 'Disk full' })
      .mockResolvedValueOnce({ url: 'http://node:4000' });
    await renderSettings();
    await enter('http://node:4000');
    await act(async () => {
      fireEvent.blur(field());
    });

    expect(commands.setSplashNodeUrl).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('reports a failed save after the page was left', async () => {
    let fail: (error: object) => void = () => undefined;
    commands.setSplashNodeUrl.mockReturnValueOnce(
      new Promise((_, reject) => (fail = reject)),
    );
    await renderSettings();
    await enter('http://node:4000');
    cleanup();
    const error = { kind: 'internal', reason: 'Disk full' };
    await act(async () => fail(error));

    expect(errors.addError.mock.calls).toEqual([[error]]);
  });

  it('cannot be changed if the saved URL is not known', async () => {
    const error = { kind: 'internal', reason: 'Error' };
    commands.networkConfig.mockRejectedValue(error);
    render(
      <I18nProvider i18n={i18n}>
        <SplashSettings />
      </I18nProvider>,
    );
    await act(async () => undefined);

    expect(errors.addError).toHaveBeenCalledWith(error);
    expect(field().disabled).toBe(true);
    expect(
      screen.getByRole<HTMLButtonElement>('button', { name: 'Reset' }).disabled,
    ).toBe(true);
  });

  it('saves when Enter is pressed', async () => {
    commands.setSplashNodeUrl.mockResolvedValue({ url: 'http://node:4000' });
    await renderSettings();
    act(() => field().focus());
    fireEvent.change(field(), { target: { value: 'http://node:4000' } });
    await act(async () => {
      fireEvent.keyDown(field(), { key: 'Enter' });
    });

    expect(commands.setSplashNodeUrl).toHaveBeenCalledTimes(1);
  });

  it('shows the reset URL after a slow save that worked', async () => {
    let finish: (saved: object) => void = () => undefined;
    commands.setSplashNodeUrl
      .mockReturnValueOnce(new Promise((resolve) => (finish = resolve)))
      .mockResolvedValueOnce({ url: DEFAULT_URL });
    await renderSettings();
    await enter('http://node:4000');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Reset' }));
    });
    await act(async () => finish({ url: 'http://node:4000' }));

    expect(field().value).toBe(DEFAULT_URL);
  });

  it('saves the old URL again if it is typed back during a slow save', async () => {
    let finish: (saved: object) => void = () => undefined;
    commands.setSplashNodeUrl
      .mockReturnValueOnce(new Promise((resolve) => (finish = resolve)))
      .mockResolvedValueOnce({ url: DEFAULT_URL });
    await renderSettings();
    await enter('http://node:4000');
    await enter(DEFAULT_URL);
    await act(async () => finish({ url: 'http://node:4000' }));

    expect(commands.setSplashNodeUrl.mock.calls).toEqual([
      [{ url: 'http://node:4000' }],
      [{ url: DEFAULT_URL }],
    ]);
    expect(field().value).toBe(DEFAULT_URL);
  });

  it('keeps what is typed during a slow save', async () => {
    let finish: (saved: object) => void = () => undefined;
    commands.setSplashNodeUrl.mockReturnValueOnce(
      new Promise((resolve) => (finish = resolve)),
    );
    await renderSettings();
    await enter('http://node:4000');
    fireEvent.change(field(), { target: { value: 'http://node:40' } });
    await act(async () => finish({ url: 'http://node:4000' }));

    expect(field().value).toBe('http://node:40');
  });

  it('knows what a slow save saved after a later one failed', async () => {
    let finish: (saved: object) => void = () => undefined;
    commands.setSplashNodeUrl
      .mockReturnValueOnce(new Promise((resolve) => (finish = resolve)))
      .mockRejectedValueOnce({ kind: 'api', reason: INVALID })
      .mockResolvedValueOnce({ url: DEFAULT_URL });
    await renderSettings();
    await enter('http://node:4000');
    await enter('node');
    await act(async () => finish({ url: 'http://node:4000' }));
    await enter(DEFAULT_URL);

    expect(commands.setSplashNodeUrl).toHaveBeenLastCalledWith({
      url: DEFAULT_URL,
    });
  });

  it('ignores a slow save that was followed by a reset', async () => {
    let fail: (error: object) => void = () => undefined;
    commands.setSplashNodeUrl
      .mockReturnValueOnce(new Promise((_, reject) => (fail = reject)))
      .mockResolvedValueOnce({ url: DEFAULT_URL });
    await renderSettings();
    await enter('node:4000');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Reset' }));
    });
    await act(async () => fail({ kind: 'api', reason: INVALID }));

    expect(screen.queryByRole('alert')).toBeNull();
    expect(field().value).toBe(DEFAULT_URL);
  });
});
