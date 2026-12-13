// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { OfferExpiry } from './OfferExpiry';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

function renderExpiry(expiresAt: number | undefined) {
  return render(
    <I18nProvider i18n={i18n}>
      <OfferExpiry expiresAt={expiresAt} />
    </I18nProvider>,
  ).container.textContent;
}

describe('OfferExpiry', () => {
  it('says when an offer never expires', () => {
    expect(renderExpiry(undefined)).toContain('Never expires');
  });

  it('shows the full year and the seconds', () => {
    // Midsummer 2125, so the year is the same in every time zone.
    const text = renderExpiry(Date.UTC(2125, 5, 15, 12, 0, 7) / 1000);

    expect(text).toContain('2125');
    expect(text).toMatch(/\d{1,2}:\d{2}:\d{2}/);
  });
});
