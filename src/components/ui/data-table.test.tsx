// @vitest-environment jsdom

import { loadCatalog } from '@/i18n';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { DataTable } from './data-table';

afterEach(cleanup);

it.each([
  ['de-DE', '1 Zeile', '2 Zeilen'],
  ['es-MX', '1 fila', '2 filas'],
  ['zh-CN', '1 行', '2 行'],
])('localizes the default row count in %s', async (locale, one, two) => {
  await loadCatalog(locale);
  const table = (data: { id: string }[]) => (
    <I18nProvider i18n={i18n}>
      <DataTable columns={[{ accessorKey: 'id', header: 'ID' }]} data={data} />
    </I18nProvider>
  );
  const view = render(table([{ id: 'a' }]));
  expect(view.container.textContent).toContain(one);
  view.rerender(table([{ id: 'a' }, { id: 'b' }]));
  expect(view.container.textContent).toContain(two);
});
