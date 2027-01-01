// @vitest-environment jsdom

import { useHandleChangeStore } from '@/lib/handles';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import App from './App';

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('@/hooks/useInitialization', () => ({
  default: () => ({ initialized: true, startupError: null }),
}));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ onFocusChanged: async () => () => undefined }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async () => vi.fn(),
}));
vi.mock('@/contexts/WalletContext', () => ({ WalletProvider: () => null }));
vi.mock('theme-o-rama', () => ({
  ThemeProvider: ({ children }: React.PropsWithChildren) => children,
  useTheme: () => ({ currentTheme: null }),
}));

afterEach(() => {
  cleanup();
  localStorage.removeItem('locale');
  useHandleChangeStore.getState().finish(false);
});

it('shows a pending handle change in the app locale and lets the user decline', async () => {
  localStorage.setItem('locale', JSON.stringify('es-MX'));
  const confirmation = useHandleChangeStore
    .getState()
    .confirm([{ handle: 'alice', previousAddress: 'old', address: 'new' }]);

  render(<App />);
  expect(
    await screen.findByRole('heading', { name: 'Cambió el alias' }),
  ).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Continuar' })).toHaveProperty(
    'disabled',
    true,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Cerrar' }));
  await expect(confirmation).resolves.toBe(false);
});
