// @vitest-environment jsdom

import { loadCatalog } from '@/i18n';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { DataTable } from './data-table';

afterEach(cleanup);

it.each([
  ['de-DE', 'Angezeigt: 1 Zeile', 'Angezeigt: 2 Zeilen'],
  ['es-MX', 'Mostrando 1 fila', 'Mostrando 2 filas'],
  ['zh-CN', '显示 1 行', '显示 2 行'],
])('localizes the default row count in %s', async (locale, one, two) => {
  await loadCatalog(locale);
  const table = (data: { id: string }[]) => (
    <I18nProvider i18n={i18n}>
      <DataTable columns={[{ accessorKey: 'id', header: 'ID' }]} data={data} />
    </I18nProvider>
  );
  const view = render(table([{ id: 'a' }]));
  expect(view.getByText(one)).toBeTruthy();
  view.rerender(table([{ id: 'a' }, { id: 'b' }]));
  expect(view.getByText(two)).toBeTruthy();
});

it.each([
  [1, 'Mostrando 1 de 1 moneda'],
  [5, 'Mostrando 1 de 5 monedas'],
] as const)(
  'uses the total of %i coins to label a page',
  async (maxRows, footer) => {
    await loadCatalog('es-MX');
    const view = render(
      <I18nProvider i18n={i18n}>
        <DataTable
          columns={[{ accessorKey: 'id', header: 'ID' }]}
          data={[{ id: 'a' }]}
          state={{ maxRows }}
          rowLabel='moneda'
          rowLabelPlural='monedas'
        />
      </I18nProvider>,
    );
    expect(view.getByText(footer)).toBeTruthy();
  },
);
