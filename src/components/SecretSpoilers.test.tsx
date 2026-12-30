// @vitest-environment jsdom

import type { KeyInfo, WalletInfo } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import type { ReactNode } from 'react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { KeyDetailsDialog } from './dialogs/KeyDetailsDialog';
import { WalletCard } from './WalletCard';

vi.mock('spoiled', () => ({
  Spoiler: (props: {
    className?: string;
    forceFallback?: boolean;
    children: ReactNode;
  }) => (
    <span
      data-testid='spoiler'
      className={props.className}
      data-renderer={props.forceFallback ? 'canvas' : 'worklet'}
    >
      {props.children}
    </span>
  ),
}));
vi.mock('@/bindings', () => ({
  commands: {
    getSecretKey: async () => ({
      secrets: { secret_key: 'test secret', mnemonic: 'test words' },
    }),
  },
}));
vi.mock('@/hooks/useErrors', () => {
  const addError = vi.fn();
  return { useErrors: () => ({ addError }) };
});
vi.mock('@/hooks/useBiometric', () => {
  const promptIfEnabled = async () => true;
  return { useBiometric: () => ({ promptIfEnabled }) };
});
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => ({}) }));
vi.mock('@/state', () => ({}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('./EmojiPicker', () => ({ EmojiPicker: () => null }));
vi.mock('./dialogs/ResyncDialog', () => ({ ResyncDialog: () => null }));
vi.mock('./dialogs/MigrationDialog', () => ({ MigrationDialog: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

afterEach(cleanup);

const key: KeyInfo = {
  fingerprint: 1,
  kind: 'bls',
  public_key: '',
  has_secrets: true,
  used_by: [],
};
const wallet: WalletInfo = {
  name: 'Disposable',
  fingerprint: 1,
  kind: 'bls',
  network_id: 'testnet11',
  emoji: null,
};

// The CSP blocks the paint worklet, which leaves the hidden text without a shimmer.
// The canvas only moves with the dialog's open animation if the spoiler is a block.
async function expectCanvasSpoilers() {
  await waitFor(() =>
    expect(
      screen
        .getAllByTestId('spoiler')
        .map((spoiler) => [
          spoiler.textContent,
          spoiler.dataset.renderer,
          spoiler.className,
        ]),
    ).toEqual([
      ['test secret', 'canvas', 'block'],
      ['test words', 'canvas', 'block'],
    ]),
  );
}

it('covers the secrets in Key Details without the paint worklet', async () => {
  render(
    <I18nProvider i18n={i18n}>
      <KeyDetailsDialog
        keyInfo={key}
        walletNames={[wallet.name]}
        onClose={vi.fn()}
      />
    </I18nProvider>,
  );
  await expectCanvasSpoilers();
});

it('covers the secrets in the wallet card without the paint worklet', async () => {
  render(
    <MemoryRouter>
      <I18nProvider i18n={i18n}>
        <WalletCard
          info={wallet}
          keyInfo={key}
          wallets={[wallet]}
          setWallets={vi.fn()}
        />
      </I18nProvider>
    </MemoryRouter>,
  );
  fireEvent.keyDown(
    screen.getByRole('button', { name: 'Wallet options for Disposable' }),
    { key: 'Enter' },
  );
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Details' }));
  await expectCanvasSpoilers();
});
