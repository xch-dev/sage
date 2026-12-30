// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import PeerList from './PeerList';

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'ios' }));
vi.mock('@/components/Layout', () => ({
  default: ({ children }: React.PropsWithChildren) => children,
}));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/hooks/useErrors', () => {
  const addError = vi.fn();
  return { useErrors: () => ({ addError }) };
});
vi.mock('@/state', () => ({
  useWalletState: () => ({
    sync: { synced_coins: 0, total_coins: 0, checked_files: 0, total_files: 0 },
  }),
}));
vi.mock('@/bindings', () => ({
  commands: {
    getPeers: async () => ({
      peers: [
        {
          ip_addr: '192.0.2.1',
          port: 8444,
          peak_height: 5,
          user_managed: true,
        },
      ],
    }),
  },
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  document.documentElement.removeAttribute('style');
});

it('uses the measured foreground on mobile peer rows across theme changes', async () => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
  const style = document.documentElement.style;
  style.setProperty('--foreground', '#aaa');
  style.setProperty('--card-foreground', '#1d2530');
  style.setProperty('--secondary', '#fff');
  render(
    <I18nProvider i18n={i18n}>
      <PeerList />
    </I18nProvider>,
  );

  const address = await screen.findByText('192.0.2.1');
  const row = address.closest<HTMLElement>('.touch-pan-y');
  expect(row?.style.backgroundColor).toBe('rgb(29, 37, 48)');
  expect(row?.classList.contains('text-foreground')).toBe(true);
  expect(row?.querySelector('.text-muted-foreground')).toBeNull();

  style.setProperty('--foreground', '#111');
  await waitFor(() =>
    expect(row?.style.backgroundColor).toBe('rgb(255, 255, 255)'),
  );
});
