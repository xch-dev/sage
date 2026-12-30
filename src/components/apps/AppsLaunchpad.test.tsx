// @vitest-environment jsdom

import { TooltipProvider } from '@/components/ui/tooltip';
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

function userApp(id: string, name: string) {
  return {
    kind: 'user',
    common: { identity: { id }, activeSnapshot: { manifest: { name } } },
  };
}

vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => vi.fn() }));
vi.mock('@/bindings', () => ({
  commands: {
    appsListInstalledApps: async () => [
      userApp('notes', 'My Notes'),
      userApp('timer-1', 'Timer <Beta/>'),
      userApp('timer-2', 'Timer <Beta/>'),
      {
        kind: 'corrupted',
        id: 'broken-app',
        error: 'Invalid manifest',
        manifestHeader: { name: '   ' },
      },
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
        <TooltipProvider>
          <AppsLaunchpad />
        </TooltipProvider>
      </AppsProvider>
    </I18nProvider>,
  );
  return screen.findByRole('button', { name: /My Notes/ });
}

function clickButton(name: string) {
  fireEvent.click(screen.getByRole('button', { name }));
}

it('focuses Cancel and restores focus to the tile without uninstalling', async () => {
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
  await waitFor(() => expect(document.activeElement).toBe(tile));
  expect(uninstall).not.toHaveBeenCalled();
});

it('identifies the selected copy after canceling a different uninstall', async () => {
  const tile = await renderLaunchpad();
  fireEvent.contextMenu(tile);
  clickButton('Uninstall');
  clickButton('Cancel');

  const copies = screen.getAllByRole('button', { name: /Timer <Beta\/>/ });
  fireEvent.contextMenu(copies[1]);
  clickButton('Uninstall');
  const dialog = screen.getByRole('dialog', {
    name: 'Uninstall Timer <Beta/>?',
  });
  expect(dialog.textContent).toContain('timer-2');
  expect(uninstall).not.toHaveBeenCalled();
  clickButton('Uninstall');
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(uninstall).toHaveBeenCalledExactlyOnceWith('timer-2');
});

it('confirms Remove using the app ID when the recovered name is blank', async () => {
  await renderLaunchpad();
  const remove = screen.getByRole('button', { name: 'Remove' });
  fireEvent.click(remove);
  expect(uninstall).not.toHaveBeenCalled();
  screen.getByRole('dialog', { name: 'Uninstall broken-app?' });
  fireEvent.keyDown(document, { key: 'Escape' });
  expect(screen.queryByRole('dialog')).toBeNull();
  await waitFor(() => expect(document.activeElement).toBe(remove));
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
