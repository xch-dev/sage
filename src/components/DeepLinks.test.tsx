// @vitest-environment jsdom

import { DeepLink } from '@/lib/deepLink';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest';

const mocks = vi.hoisted(() => ({
  link: null as DeepLink | null,
  hasTurn: true,
  confirmLink: vi.fn(),
  dismissLink: vi.fn(),
}));

vi.mock('@/hooks/useDeepLink', () => ({
  useDeepLink: () => ({
    linkToConfirm: mocks.link,
    confirmLink: mocks.confirmLink,
    dismissLink: mocks.dismissLink,
  }),
}));
vi.mock('@/contexts/PromptTurnContext', () => ({
  usePromptTurn: (_kind: string, id: string | null) =>
    id !== null && mocks.hasTurn,
}));
vi.mock('theme-o-rama', () => ({
  useTheme: () => ({ currentTheme: null }),
}));

import { DeepLinks } from './DeepLinks';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

beforeEach(() => {
  vi.clearAllMocks();
  mocks.link = { action: 'send', address: 'xch1abc' };
  mocks.hasTurn = true;
});

afterEach(cleanup);

const show = () =>
  render(
    <I18nProvider i18n={i18n}>
      <DeepLinks />
    </I18nProvider>,
  );

describe('DeepLinks', () => {
  it('asks with Cancel focused, so a stray Enter opens nothing', () => {
    show();
    screen.getByText('Open this link?');
    screen.getByText('xch1abc');
    expect(document.activeElement?.textContent).toBe('Cancel');

    fireEvent.click(screen.getByRole('button', { name: 'Open' }));
    expect(mocks.confirmLink).toHaveBeenCalledTimes(1);
  });

  it('dismisses the link with Cancel or Escape', () => {
    show();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(mocks.dismissLink).toHaveBeenCalledTimes(2);
    expect(mocks.confirmLink).not.toHaveBeenCalled();
  });

  it('warns that an offer can load images, and names the app to install', () => {
    mocks.link = { action: 'take_offer', offer: 'offer1abc' };
    show();
    screen.getByText(/can reveal your IP address/);
    cleanup();

    mocks.link = { action: 'install_app', url: 'https://xch.place/' };
    show();
    screen.getByText('https://xch.place/');
  });

  it('says that the site is unknown, without showing the connection secret', () => {
    const uri = `wc:${'a1'.repeat(32)}@2?relay-protocol=irn&symKey=${'b2'.repeat(32)}`;
    mocks.link = { action: 'connect', uri };
    show();
    screen.getByText(/doesn't know which site yet/);
    expect(document.body.innerHTML).not.toContain('a1a1');
    expect(document.body.innerHTML).not.toContain('b2b2');
    expect(screen.queryByText(/will be lost/)).toBeNull();
  });

  it('waits its turn behind other prompts', () => {
    mocks.hasTurn = false;
    show();
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});
