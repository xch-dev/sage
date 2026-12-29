// @vitest-environment jsdom

import { loadCatalog } from '@/i18n';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { Sheet, SheetContent, SheetTitle } from './sheet';

afterEach(cleanup);

it('announces the navigation sheet close button in the active language', async () => {
  await loadCatalog('es-MX');
  const view = render(
    <I18nProvider i18n={i18n}>
      <Sheet open>
        <SheetContent aria-describedby={undefined}>
          <SheetTitle>Menú</SheetTitle>
        </SheetContent>
      </Sheet>
    </I18nProvider>,
  );
  expect(view.getByRole('button', { name: 'Cerrar' })).toBeTruthy();
});
