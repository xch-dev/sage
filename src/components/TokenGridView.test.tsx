// @vitest-environment jsdom

import { TooltipProvider } from '@/components/ui/tooltip';
import { PricedTokenRecord } from '@/types/TokenViewProps';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { TokenGridView } from './TokenGridView';

vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/hooks/useNetwork', () => ({ useNetwork: () => ({}) }));
vi.mock('@/hooks/usePrices', () => ({
  usePrices: () => ({ fiatCurrency: null }),
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(cleanup);

const token = (asset_id: string | null, name: string) =>
  ({
    asset_id,
    name,
    ticker: name,
    precision: 0,
    balance: 5,
    visible: true,
  }) as PricedTokenRecord;

async function openMenu(name: string) {
  const actionHandlers = {
    onRefreshInfo: vi.fn(),
    onToggleVisibility: vi.fn(),
  };
  render(
    <I18nProvider i18n={i18n}>
      <TooltipProvider>
        <MemoryRouter initialEntries={['/wallet']}>
          <Routes>
            <Route
              path='/wallet'
              element={
                <TokenGridView
                  tokens={[token(null, 'TXCH'), token('ca', 'DUSD')]}
                  actionHandlers={actionHandlers}
                />
              }
            />
            <Route path='*' element={<p>Token page</p>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </I18nProvider>,
  );
  fireEvent.keyDown(
    screen.getByRole('button', { name: `Options for ${name}` }),
    {
      key: 'Enter',
    },
  );
  await screen.findByRole('menu');
  return actionHandlers;
}

it("acts on a token from its menu without opening the token's page", async () => {
  const { onToggleVisibility } = await openMenu('DUSD');
  fireEvent.click(screen.getByRole('menuitem', { name: 'Hide Asset' }));

  expect(onToggleVisibility).toHaveBeenCalledWith(token('ca', 'DUSD'));
  expect(screen.queryByText('Token page')).toBeNull();
});

it('only offers what makes sense for XCH in its menu', async () => {
  await openMenu('TXCH');
  expect(
    screen.getAllByRole('menuitem').map((item) => item.textContent),
  ).toEqual(['Copy Balance']);
});
