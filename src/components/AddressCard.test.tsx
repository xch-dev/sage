// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { AddressCard } from './AddressCard';

const { writeText, drawn } = vi.hoisted(() => ({
  writeText: vi.fn(),
  drawn: vi.fn(),
}));

vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText }));
vi.mock('qr-code-styling', () => ({
  default: class {
    constructor(options: { data: string }) {
      drawn(options.data);
    }
    getRawData = async () => null;
  },
}));

vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(cleanup);

it('copies the address it shows, and draws its QR code once', async () => {
  writeText.mockResolvedValue(undefined);
  render(
    <I18nProvider i18n={i18n}>
      <AddressCard address='txch1mine' />
    </I18nProvider>,
  );
  expect(screen.getByText('txch1mine')).toBeTruthy();

  fireEvent.click(screen.getByRole('button', { name: 'Copy address' }));

  expect(await screen.findByRole('button', { name: 'Copied' })).toBeTruthy();
  expect(writeText).toHaveBeenCalledWith('txch1mine');
  expect(drawn.mock.calls).toEqual([['txch1mine']]);
});
