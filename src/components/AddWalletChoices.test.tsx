// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter, useLocation } from 'react-router-dom';
import { afterEach, expect, it } from 'vitest';
import { AddWalletChoices } from './AddWalletChoices';

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(cleanup);

function Path() {
  return <output>{useLocation().pathname}</output>;
}

it.each([
  [/^Wallet/, '/create'],
  [/^Seed Phrase or Key/, '/import'],
  [/^Addresses to Watch/, '/import/addresses'],
])('leads from %s to %s', (name, path) => {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <AddWalletChoices />
        <Path />
      </MemoryRouter>
    </I18nProvider>,
  );
  const choice = screen.getByRole('button', { name });
  // A hover background would need text colors to match in every theme.
  expect(choice.className).toMatch(/hover:border-/);
  expect(choice.className).not.toMatch(/hover:bg-/);

  fireEvent.click(choice);
  expect(screen.getByRole('status').textContent).toBe(path);
});
