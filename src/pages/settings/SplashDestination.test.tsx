// @vitest-environment jsdom

// Changes the Splash node in Settings, and then checks where the dialog sends
// an offer, with a stand-in for the backend that both of them share.

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const OLD = 'http://localhost:4000';
const NEW = 'http://192.168.1.20:4000';

const backend = vi.hoisted(() => {
  const state = {
    url: '',
    /** The addresses that offers were sent to. */
    sentTo: [] as string[],
    /** Commands run in order, like the readers and writers of the app's lock. */
    queue: Promise.resolve() as Promise<unknown>,
  };
  const enqueue = <T,>(run: () => T) => {
    const result = state.queue.then(run);
    state.queue = result.catch(() => undefined);
    return result;
  };
  const commands = {
    networkConfig: () => enqueue(() => ({ splash_node_url: state.url })),
    setSplashNodeUrl: ({ url }: { url: string | null }) =>
      enqueue(() => {
        if (url !== null && !url.startsWith('http://')) {
          throw { kind: 'api', reason: 'Invalid Splash node URL' };
        }
        if (url?.includes('unsaved')) {
          throw { kind: 'internal', reason: 'Disk full' };
        }
        state.url = url ?? 'http://localhost:4000';
        return { url: state.url };
      }),
    getOffer: ({ offer_id }: { offer_id: string }) =>
      Promise.resolve({
        offer: { offer_id, summary: { maker: [], taker: [] } },
      }),
    submitOfferToSplash: async ({ node_url }: { node_url: string }) => {
      state.sentTo.push(node_url);
    },
  };
  return { state, commands };
});

vi.mock('@/bindings', () => ({ commands: backend.commands }));
vi.mock('@/state', () => ({ clearState: vi.fn(), fetchState: vi.fn() }));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ isTransactionDisabled: false }),
}));
vi.mock('@/hooks/useNetwork', () => ({
  useNetwork: () => ({ network: 'mainnet', isTestnet: false }),
}));
vi.mock('@tauri-apps/plugin-opener', () => ({ openUrl: vi.fn() }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));
vi.mock('@/hooks/useErrors', () => {
  const errors = { addError: vi.fn() };
  return { useErrors: () => errors };
});

import { SubmitToSplashDialog } from '@/components/dialogs/SubmitToSplashDialog';
import { SplashSettings } from './NetworkSettings';

i18n.loadAndActivate({ locale: 'en', messages: {} });

const settle = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve));
  });

async function show(ui: React.ReactNode) {
  cleanup();
  render(<I18nProvider i18n={i18n}>{ui}</I18nProvider>);
  await settle();
}

/** Something else uses the backend, so nothing is saved until it's released. */
function keepBusy(): () => Promise<void> {
  let release: () => void = () => undefined;
  const busy = new Promise<void>((resolve) => (release = resolve));
  backend.state.queue = backend.state.queue.then(() => busy);
  return async () => {
    release();
    await settle();
  };
}

function field() {
  return screen.getByLabelText<HTMLInputElement>('Splash Node URL', {
    selector: 'input',
  });
}

function type(url: string) {
  fireEvent.change(field(), { target: { value: url } });
}

async function enter(url: string) {
  type(url);
  fireEvent.blur(field());
  await settle();
}

const openDialog = () =>
  show(<SubmitToSplashDialog open onOpenChange={vi.fn()} offerIds={['a']} />);

const submit = () =>
  screen.getByRole<HTMLButtonElement>('button', { name: /^Submit / });

/**
 * Confirms the offer, checking that it's sent to the address that's shown, and
 * that the warning about its connection is for that address too.
 */
async function expectSentTo(url: string) {
  expect(screen.getByText(url)).toBeDefined();
  // Only NEW is on another device.
  expect(screen.queryByRole('note') !== null).toBe(url === NEW);
  fireEvent.click(submit());
  await settle();
  expect(backend.state.sentTo).toEqual([url]);
}

beforeEach(async () => {
  Object.assign(backend.state, {
    url: OLD,
    sentTo: [],
    queue: Promise.resolve(),
  });
  await show(<SplashSettings />);
});

describe('the node an offer is sent to after a slow save', () => {
  it('is the saved one if the field was edited but not saved', async () => {
    const release = keepBusy();
    await enter(NEW);
    type('http://192.168.1.2');
    await release();
    expect(field().value).toBe('http://192.168.1.2');

    await openDialog();
    await expectSentTo(NEW);
  });

  it('is the saved one if a later address was refused', async () => {
    const release = keepBusy();
    await enter(NEW);
    await enter('node');
    await release();
    expect(screen.getByRole('alert').textContent).toMatch(/Invalid/);

    await openDialog();
    await expectSentTo(NEW);
  });

  it('is the last one that was saved if a later save failed', async () => {
    const release = keepBusy();
    await enter(NEW);
    await enter('http://unsaved:4000');
    await release();
    expect(screen.getByRole('alert').textContent).toBe('Disk full');

    await openDialog();
    await expectSentTo(NEW);
  });

  it('is the old one if it was typed back', async () => {
    const release = keepBusy();
    await enter(NEW);
    await enter(OLD);
    await release();
    expect(field().value).toBe(OLD);

    await openDialog();
    await expectSentTo(OLD);
  });

  it('is the default after a reset, if the field is only visited', async () => {
    await enter(NEW);
    const release = keepBusy();
    fireEvent.click(screen.getByRole('button', { name: 'Reset' }));
    fireEvent.focus(field());
    fireEvent.blur(field());
    await release();
    expect(field().value).toBe(OLD);

    await openDialog();
    await expectSentTo(OLD);
  });

  it('is known before the offer can be submitted', async () => {
    const release = keepBusy();
    await enter(NEW);

    await openDialog();
    expect(submit().disabled).toBe(true);

    await release();
    await expectSentTo(NEW);
  });

  it('is the one shown, even if it changes while the dialog is open', async () => {
    await openDialog();
    await act(() => backend.commands.setSplashNodeUrl({ url: NEW }));

    await expectSentTo(OLD);
  });
});
