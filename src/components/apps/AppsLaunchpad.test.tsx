// @vitest-environment jsdom

import { AppsProvider } from '@/contexts/AppsContext';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { AppsLaunchpad } from './AppsLaunchpad';

const uninstall = vi.hoisted(() => vi.fn());

vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('@/bindings', () => ({
  commands: {
    appsListInstalledApps: async () => [
      {
        kind: 'user',
        common: {
          identity: { id: 'notes' },
          activeSnapshot: { manifest: { name: 'My Notes' } },
        },
      },
      { kind: 'corrupted', id: 'broken-app', error: 'Invalid manifest' },
    ],
    appsListRuntimes: async () => [],
    appsGetSandboxState: async () => null,
    appsGetAppLaunchGate: async () => ({ allowed: true }),
    appsGetAutoUpdateEnabled: async () => false,
    appsUninstallApp: uninstall,
  },
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(() => {
  cleanup();
  uninstall.mockReset();
});

async function renderLaunchpad() {
  render(
    <I18nProvider i18n={i18n}>
      <AppsProvider>
        <AppsLaunchpad />
      </AppsProvider>
    </I18nProvider>,
  );
  return screen.findByRole('button', { name: /My Notes/ });
}

function clickButton(name: string) {
  fireEvent.click(screen.getByRole('button', { name }));
}

it('waits for confirmation and lets the user cancel an uninstall', async () => {
  const tile = await renderLaunchpad();
  fireEvent.contextMenu(tile);
  clickButton('Uninstall');

  expect(uninstall).not.toHaveBeenCalled();
  screen.getByRole('dialog', { name: 'Uninstall My Notes?' });
  expect(document.activeElement).toBe(
    screen.getByRole('button', { name: 'Cancel' }),
  );
  clickButton('Cancel');
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(uninstall).not.toHaveBeenCalled();

  fireEvent.contextMenu(tile);
  clickButton('Uninstall');
  clickButton('Uninstall');
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(uninstall).toHaveBeenCalledExactlyOnceWith('notes');
});

it('also confirms Remove when only the corrupted app ID is available', async () => {
  await renderLaunchpad();
  clickButton('Remove');
  expect(uninstall).not.toHaveBeenCalled();
  screen.getByRole('dialog', { name: 'Uninstall broken-app?' });
  fireEvent.keyDown(document, { key: 'Escape' });
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(uninstall).not.toHaveBeenCalled();

  clickButton('Remove');
  clickButton('Uninstall');
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(uninstall).toHaveBeenCalledExactlyOnceWith('broken-app');
});

it('blocks duplicate uninstalls and allows retry after a failure', async () => {
  let rejectUninstall!: (error: Error) => void;
  uninstall.mockReturnValueOnce(
    new Promise((_, reject) => {
      rejectUninstall = reject;
    }),
  );
  const tile = await renderLaunchpad();
  fireEvent.contextMenu(tile);
  clickButton('Uninstall');
  clickButton('Uninstall');
  clickButton('Uninstalling…');
  fireEvent.keyDown(document, { key: 'Escape' });
  expect(uninstall).toHaveBeenCalledExactlyOnceWith('notes');
  screen.getByRole('dialog');

  rejectUninstall(new Error('The app could not be stopped.'));
  expect((await screen.findByRole('alert')).textContent).toContain(
    'The app could not be stopped.',
  );
  clickButton('Uninstall');
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(uninstall).toHaveBeenCalledTimes(2);
  expect(uninstall).toHaveBeenLastCalledWith('notes');
});
