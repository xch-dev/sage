// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest';

const commands = vi.hoisted(() => ({
  networkConfig: vi.fn(),
  submitOfferToSplash: vi.fn(),
}));
const network = vi.hoisted(() => ({ isTestnet: false }));

vi.mock('@/bindings', () => ({ commands }));
vi.mock('@/hooks/useNetwork', () => ({ useNetwork: () => network }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({ currentTheme: null }) }));

import { SubmitToSplashDialog } from './SubmitToSplashDialog';

const NODE_URL = 'http://192.168.1.20:4000';
const onOpenChange = vi.fn();

async function open(offerIds: string[]) {
  render(
    <I18nProvider i18n={i18n}>
      <SubmitToSplashDialog
        open
        onOpenChange={onOpenChange}
        offerIds={offerIds}
      />
    </I18nProvider>,
  );
  await screen.findByText(NODE_URL);
}

function button(name: string) {
  return screen.getByRole<HTMLButtonElement>('button', { name });
}

async function click(name: string) {
  await act(async () => {
    fireEvent.click(button(name));
  });
}

function submittedIds() {
  return commands.submitOfferToSplash.mock.calls.map(([req]) => req.offer_id);
}

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

beforeEach(() => {
  network.isTestnet = false;
  commands.networkConfig.mockResolvedValue({ splash_node_url: NODE_URL });
  commands.submitOfferToSplash.mockResolvedValue({});
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

describe('SubmitToSplashDialog', () => {
  it('says where the offer goes, and sends nothing until it is confirmed', async () => {
    await open(['a']);

    expect(screen.getByText(/makes the offer public/)).toBeDefined();
    expect(screen.queryByText(/--testnet/)).toBeNull();
    expect(commands.submitOfferToSplash).not.toHaveBeenCalled();

    await click('Submit to Splash');

    expect(commands.submitOfferToSplash.mock.calls).toEqual([
      [{ offer_id: 'a', node_url: NODE_URL }],
    ]);
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
    expect(screen.queryByRole('button', { name: /Submit/ })).toBeNull();
  });

  it('sends nothing when it is cancelled', async () => {
    await open(['a']);
    await click('Cancel');

    expect(onOpenChange).toHaveBeenCalledWith(false);
    expect(commands.submitOfferToSplash).not.toHaveBeenCalled();
  });

  it('says that the node has to be on the testnet too', async () => {
    network.isTestnet = true;
    await open(['a']);

    expect(screen.getByText(/--testnet/)).toBeDefined();
  });

  it('submits once when it is clicked twice', async () => {
    let finish: () => void = () => undefined;
    commands.submitOfferToSplash.mockReturnValue(
      new Promise<void>((resolve) => (finish = resolve)),
    );
    await open(['a']);
    const submit = button('Submit to Splash');

    // Both clicks land before React can disable the button.
    act(() => {
      submit.click();
      submit.click();
    });

    expect(button('Submitting...').disabled).toBe(true);
    expect(button('Cancel').disabled).toBe(true);
    await act(async () => finish());
    expect(commands.submitOfferToSplash).toHaveBeenCalledTimes(1);
  });

  it('shows why it failed, and can be tried again', async () => {
    commands.submitOfferToSplash.mockRejectedValueOnce({
      kind: 'internal',
      reason: "Couldn't connect to the Splash node",
    });
    await open(['a']);
    await click('Submit to Splash');

    expect(screen.getByRole('alert').textContent).toBe(
      "Couldn't connect to the Splash node",
    );
    expect(screen.queryByText('Submitted to Splash')).toBeNull();

    await click('Try Again');

    expect(screen.getByText('Submitted to Splash')).toBeDefined();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('stops at a node that does not answer, and only retries what is left', async () => {
    commands.submitOfferToSplash
      .mockResolvedValueOnce({})
      .mockRejectedValueOnce({ kind: 'internal', reason: 'No answer' });
    await open(['a', 'b', 'c']);
    await click('Submit to Splash');

    expect(submittedIds()).toEqual(['a', 'b']);
    expect(screen.getByText('1 of 3 offers submitted')).toBeDefined();

    commands.submitOfferToSplash.mockClear();
    await click('Try Again');

    expect(submittedIds()).toEqual(['b', 'c']);
    expect(screen.getByText('3 of 3 offers submitted')).toBeDefined();
    expect(screen.getByText('Submitted to Splash')).toBeDefined();
  });

  it('carries on past an offer that is refused, without claiming it was sent', async () => {
    commands.submitOfferToSplash.mockImplementation(async ({ offer_id }) => {
      if (offer_id === 'b') throw { kind: 'api', reason: 'Refused' };
    });
    await open(['a', 'b', 'c']);
    await click('Submit to Splash');

    expect(submittedIds()).toEqual(['a', 'b', 'c']);
    expect(screen.getByText('2 of 3 offers submitted')).toBeDefined();
    expect(screen.getByRole('alert').textContent).toBe('Refused');
    expect(screen.queryByText('Submitted to Splash')).toBeNull();
  });

  it('can be stopped between offers', async () => {
    let finish: () => void = () => undefined;
    commands.submitOfferToSplash.mockReturnValueOnce(
      new Promise<void>((resolve) => (finish = resolve)),
    );
    await open(['a', 'b']);
    await click('Submit to Splash');
    await click('Stop');
    await act(async () => finish());

    expect(submittedIds()).toEqual(['a']);
    expect(screen.getByText('1 of 2 offers submitted')).toBeDefined();
  });
});
