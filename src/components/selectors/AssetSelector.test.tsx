// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { bech32m } from 'bech32';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

const liveOption = {
  launcher_id: 'option1live',
  name: 'Live option',
  expiration_seconds: 4102444800,
  underlying_asset: { kind: 'token', ticker: 'CAT', precision: 3 },
  underlying_amount: '1234000',
  strike_asset: { kind: 'token', ticker: 'XCH', precision: 12 },
  strike_amount: '12345678901234567',
};

vi.mock('@/bindings', () => ({
  commands: {
    getCats: vi.fn(() =>
      Promise.resolve({
        cats: [
          {
            asset_id: 'cat1',
            name: 'Cat',
            ticker: 'CAT',
            precision: 3,
            balance: '500000',
            selectable_balance: '500000',
            visible: true,
          },
        ],
      }),
    ),
    getToken: vi.fn(() =>
      Promise.resolve({
        token: {
          asset_id: null,
          name: 'Chia',
          ticker: 'XCH',
          precision: 12,
          balance: '10000000000000',
          selectable_balance: '10000000000000',
          visible: true,
        },
      }),
    ),
    getAllCats: vi.fn(() => Promise.resolve({ cats: [] })),
    getOffersForAsset: vi.fn(() => Promise.resolve({ offers: [] })),
    getNfts: vi.fn(() =>
      Promise.resolve({
        nfts: [
          {
            launcher_id: 'nft1first',
            name: 'First NFT',
            metadata_updater_kind: null,
          },
          {
            launcher_id: 'nft1second',
            name: 'Second NFT',
            metadata_updater_kind: null,
          },
        ],
        total: 2,
      }),
    ),
    getNft: vi.fn(() => Promise.resolve({ nft: null })),
    getOption: vi.fn(({ option_id }: { option_id: string }) =>
      Promise.resolve({
        option: option_id === liveOption.launcher_id ? liveOption : null,
      }),
    ),
    getOptions: vi.fn(() =>
      Promise.resolve({
        options: [
          liveOption,
          {
            launcher_id: 'option1expired',
            name: 'Expired option',
            expiration_seconds: 1,
            underlying_asset: { kind: 'token', ticker: 'CAT', precision: 3 },
            underlying_amount: 1000,
            strike_asset: { kind: 'token', ticker: 'XCH', precision: 12 },
            strike_amount: 1000000000000,
          },
        ],
      }),
    ),
    getNftThumbnail: vi.fn(() => Promise.resolve({ thumbnail: null })),
  },
  events: { syncEvent: { listen: vi.fn(() => Promise.resolve(vi.fn())) } },
}));
vi.mock('@/components/ui/masked-input', () => ({
  TokenAmountInput: (props: {
    'aria-label': string;
    value: string;
    onValueChange: (
      values: { value: string },
      sourceInfo: { source: 'prop' | 'event' },
    ) => void;
  }) => (
    <input
      aria-label={props['aria-label']}
      value={props.value}
      onChange={(e) =>
        props.onValueChange({ value: e.target.value }, { source: 'event' })
      }
      // Stands in for the input reporting a value it was given.
      onBlur={() =>
        props.onValueChange({ value: props.value }, { source: 'prop' })
      }
    />
  ),
}));

import { commands, TokenRecord } from '@/bindings';
import { SwapPriceControl } from '@/hooks/useOfferPriceControl';
import { Assets } from '@/state';
import { AssetSelector } from './AssetSelector';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
  // cmdk and Radix use these, and jsdom doesn't have them.
  globalThis.ResizeObserver ??= class {
    observe() {
      return undefined;
    }
    unobserve() {
      return undefined;
    }
    disconnect() {
      return undefined;
    }
  };
  Element.prototype.scrollIntoView ??= vi.fn();
});

afterEach(cleanup);

function renderOffering(assets: Assets, fee = '0', offering = true) {
  const setAssets = vi.fn();
  render(
    <I18nProvider i18n={i18n}>
      <AssetSelector
        offering={offering}
        prefix='offer'
        assets={assets}
        setAssets={setAssets}
        fee={fee}
      />
    </I18nProvider>,
  );
  return setAssets;
}

const tokens = (assetId: string | null, amount: string): Assets => ({
  tokens: [{ asset_id: assetId, amount }],
  nfts: [],
  options: [],
});

describe('AssetSelector offered tokens', () => {
  it('shows the spendable balance under the row', async () => {
    renderOffering(tokens('cat1', ''));
    expect(await screen.findByText(/500 CAT spendable/)).toBeTruthy();
  });

  it('flags an amount above the spendable balance', async () => {
    renderOffering(tokens('cat1', '501'));
    expect(
      await screen.findByText('More than your spendable balance'),
    ).toBeTruthy();
  });

  it('counts the network fee against an XCH amount', async () => {
    renderOffering(tokens(null, '10'), '0.5');
    expect(
      await screen.findByText(
        'More than your spendable balance after the network fee',
      ),
    ).toBeTruthy();
  });

  it('fills in the spendable balance less the fee with Max', async () => {
    const setAssets = renderOffering(tokens(null, ''), '0.5');
    await screen.findByText(/XCH spendable/);

    fireEvent.click(
      screen.getByRole('button', { name: 'Use maximum spendable balance' }),
    );

    expect(setAssets).toHaveBeenCalledWith(tokens(null, '9.5'));
  });
});

function renderSelector(props: {
  assets: Assets;
  offering?: boolean;
  emptyMessage?: string;
  priceControl?: SwapPriceControl;
}) {
  const setAssets = vi.fn();
  render(
    <I18nProvider i18n={i18n}>
      <AssetSelector
        offering={props.offering}
        prefix='test'
        assets={props.assets}
        setAssets={setAssets}
        emptyMessage={props.emptyMessage}
        priceControl={props.priceControl}
        fee='0'
      />
    </I18nProvider>,
  );
  return setAssets;
}

const noAssets: Assets = { tokens: [], nfts: [], options: [] };

describe('AssetSelector balance edges', () => {
  it('accepts an amount equal to the spendable balance', async () => {
    renderOffering(tokens('cat1', '500'));
    await screen.findByText(/500 CAT spendable/);
    expect(screen.queryByText(/More than your spendable balance/)).toBeNull();
  });

  it('only takes the network fee off XCH', async () => {
    renderOffering(tokens('cat1', '500'), '0.5');
    await screen.findByText(/500 CAT spendable/);
    expect(screen.queryByText(/More than your spendable balance/)).toBeNull();
  });
});

describe('AssetSelector requested tokens', () => {
  it("doesn't show a balance, Max or a balance error", async () => {
    renderSelector({ assets: tokens('cat1', '501') });
    // Give any balance lookup the chance to finish.
    await act(async () => undefined);

    expect(screen.queryByText(/spendable/)).toBeNull();
    expect(
      screen.queryByRole('button', { name: 'Use maximum spendable balance' }),
    ).toBeNull();
    expect(screen.queryByText(/More than your spendable balance/)).toBeNull();
  });
});

describe('AssetSelector layout', () => {
  it('shows the empty message only while nothing has been added', () => {
    renderSelector({ assets: noAssets, emptyMessage: 'Nothing yet' });
    expect(screen.getByText('Nothing yet')).toBeTruthy();

    cleanup();
    renderSelector({
      assets: { ...noAssets, nfts: [''] },
      emptyMessage: 'Nothing yet',
    });
    expect(screen.queryByText('Nothing yet')).toBeNull();
  });

  it('stores a pasted NFT ID without surrounding whitespace', () => {
    const setAssets = renderSelector({
      assets: { ...noAssets, nfts: [''] },
    });

    fireEvent.change(screen.getByLabelText('NFT ID'), {
      target: { value: '  nft1example\n' },
    });
    expect(setAssets).toHaveBeenCalledWith({
      ...noAssets,
      nfts: ['nft1example'],
    });
  });
});

const empty: Assets = { tokens: [], nfts: [], options: [] };

describe('AssetSelector pickers', () => {
  it('adds a token row only once a token is picked', async () => {
    const setAssets = renderOffering(empty);

    fireEvent.click(screen.getByRole('button', { name: 'Token' }));
    fireEvent.click(await screen.findByRole('option', { name: /Cat/ }));

    expect(setAssets).toHaveBeenCalledTimes(1);
    expect(setAssets).toHaveBeenCalledWith(tokens('cat1', ''));
  });

  it("won't offer a token twice", async () => {
    renderOffering(tokens('cat1', '1'));

    fireEvent.click(screen.getByRole('button', { name: 'Token' }));
    const option = await screen.findByRole('option', { name: /Cat/ });
    expect(option.getAttribute('aria-disabled')).toBe('true');
  });

  it('requests a CAT by a pasted asset ID', async () => {
    const assetId = 'ab'.repeat(32);
    const setAssets = renderOffering(empty, '0', false);

    fireEvent.click(screen.getByRole('button', { name: 'Token' }));
    fireEvent.change(
      await screen.findByPlaceholderText('Search tokens or paste an asset ID'),
      { target: { value: assetId } },
    );
    fireEvent.click(
      await screen.findByRole('option', { name: /Request this asset ID/ }),
    );

    expect(setAssets).toHaveBeenCalledWith(tokens(assetId, ''));
  });

  it('toggles offered NFTs from the picker', async () => {
    const setAssets = renderOffering({ ...empty, nfts: ['nft1first'] });

    fireEvent.click(screen.getByRole('button', { name: 'NFT' }));
    fireEvent.click(await screen.findByRole('option', { name: /Second NFT/ }));
    expect(setAssets).toHaveBeenLastCalledWith({
      ...empty,
      nfts: ['nft1first', 'nft1second'],
    });

    fireEvent.click(screen.getByRole('option', { name: /First NFT/ }));
    expect(setAssets).toHaveBeenLastCalledWith(empty);
  });

  it('finds a pasted option ID among the options the wallet holds', async () => {
    const optionId = bech32m.encode(
      'option',
      bech32m.toWords(new Uint8Array(32).fill(5)),
    );
    renderOffering(empty);

    fireEvent.click(screen.getByRole('button', { name: 'Option' }));
    await screen.findByRole('option', { name: /Live option/ });
    // The backend only returns options the wallet holds, and this isn't one.
    vi.mocked(commands.getOptions).mockResolvedValueOnce({
      options: [],
    } as unknown as Awaited<ReturnType<typeof commands.getOptions>>);
    fireEvent.change(
      screen.getByPlaceholderText('Search options or paste an option ID'),
      { target: { value: optionId } },
    );

    expect(
      await screen.findByText(
        "This option isn't in your wallet, or has expired.",
      ),
    ).toBeTruthy();
    expect(commands.getOptions).toHaveBeenLastCalledWith(
      expect.objectContaining({ find_value: optionId }),
    );
  });

  it('searches options by what was typed', async () => {
    renderOffering(empty);

    fireEvent.click(screen.getByRole('button', { name: 'Option' }));
    await screen.findByRole('option', { name: /Live option/ });
    fireEvent.change(
      screen.getByPlaceholderText('Search options or paste an option ID'),
      { target: { value: 'Live' } },
    );

    await waitFor(() =>
      expect(commands.getOptions).toHaveBeenLastCalledWith(
        expect.objectContaining({ find_value: 'Live' }),
      ),
    );
  });

  it('only offers currently owned NFTs when searching by ID', async () => {
    const nftId = bech32m.encode(
      'nft',
      bech32m.toWords(new Uint8Array(32).fill(7)),
    );
    renderOffering(empty);
    fireEvent.click(screen.getByRole('button', { name: 'NFT' }));
    await screen.findByRole('option', { name: /First NFT/ });
    vi.mocked(commands.getNfts).mockResolvedValueOnce({ nfts: [], total: 0 });
    fireEvent.change(
      screen.getByPlaceholderText('Search by name or paste an NFT ID'),
      { target: { value: nftId } },
    );
    await screen.findByText('No visible NFT matches this ID.');
    expect(commands.getNfts).toHaveBeenLastCalledWith(
      expect.objectContaining({
        nft_id: nftId,
        name: null,
        include_hidden: false,
      }),
    );
    expect(screen.queryByRole('option')).toBeNull();
  });

  it('searches NFTs by name', async () => {
    renderOffering(empty);

    fireEvent.click(screen.getByRole('button', { name: 'NFT' }));
    await screen.findByRole('option', { name: /First NFT/ });
    fireEvent.change(
      screen.getByPlaceholderText('Search by name or paste an NFT ID'),
      { target: { value: 'First' } },
    );

    await waitFor(() =>
      expect(commands.getNfts).toHaveBeenLastCalledWith(
        expect.objectContaining({ name: 'First', limit: 20 }),
      ),
    );
  });

  it('loads thumbnails for the latest NFT search, not an earlier one', async () => {
    const nft = (id: string, name: string) => ({
      launcher_id: id,
      name,
      metadata_updater_kind: null,
    });
    type NftsResponse = Awaited<ReturnType<typeof commands.getNfts>>;
    let finishFirst: (value: NftsResponse) => void = () => undefined;
    vi.mocked(commands.getNfts)
      .mockReturnValueOnce(
        new Promise<NftsResponse>((resolve) => {
          finishFirst = resolve;
        }),
      )
      .mockResolvedValueOnce({
        nfts: [nft('nft1searched', 'Searched NFT')],
        total: 1,
      } as unknown as Awaited<ReturnType<typeof commands.getNfts>>);
    renderOffering(empty);

    // Search while the first list is still loading, then let it finish last.
    fireEvent.click(screen.getByRole('button', { name: 'NFT' }));
    fireEvent.change(
      await screen.findByPlaceholderText('Search by name or paste an NFT ID'),
      { target: { value: 'Searched' } },
    );
    await screen.findByRole('option', { name: /Searched NFT/ });
    vi.mocked(commands.getNftThumbnail).mockClear();
    await act(async () => {
      finishFirst({
        nfts: [nft('nft1stale', 'Stale NFT')],
        total: 1,
      } as unknown as NftsResponse);
    });

    expect(screen.getByRole('option', { name: /Searched NFT/ })).toBeTruthy();
    expect(commands.getNftThumbnail).not.toHaveBeenCalledWith({
      nft_id: 'nft1stale',
    });
  });

  it('loads more NFTs when there are more than fit', async () => {
    vi.mocked(commands.getNfts).mockResolvedValueOnce({
      nfts: [
        {
          launcher_id: 'nft1first',
          name: 'First NFT',
          metadata_updater_kind: null,
        },
      ],
      total: 25,
    } as unknown as Awaited<ReturnType<typeof commands.getNfts>>);
    renderOffering(empty);

    fireEvent.click(screen.getByRole('button', { name: 'NFT' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Show more' }));

    await waitFor(() =>
      expect(commands.getNfts).toHaveBeenLastCalledWith(
        expect.objectContaining({ limit: 40 }),
      ),
    );
  });

  it('adds unexpired options from the picker', async () => {
    const setAssets = renderOffering(empty);

    fireEvent.click(screen.getByRole('button', { name: 'Option' }));
    const option = await screen.findByRole('option', { name: /Live option/ });
    const expiry = new Date(4102444800 * 1000).toLocaleDateString(undefined, {
      dateStyle: 'medium',
    });
    const terms = screen.getByText(
      `1,234 CAT for 12,345.678901234567 XCH, expires ${expiry}`,
    );
    // Otherwise same-pair contracts can look identical in a narrow picker.
    expect(terms.closest('.truncate')).toBeNull();
    expect(screen.queryByRole('option', { name: /Expired option/ })).toBeNull();

    fireEvent.click(option);
    expect(setAssets).toHaveBeenLastCalledWith({
      ...empty,
      options: ['option1live'],
    });
  });

  it('lets selected option rows grow to keep the expiry visible', async () => {
    renderOffering({ ...empty, options: [liveOption.launcher_id] });
    const terms = await screen.findByText(
      /1,234 CAT for 12,345.678901234567 XCH, expires /,
    );
    expect(terms.closest('.truncate, .h-12')).toBeNull();
  });

  it('preserves exact option amounts with German separators in both rows', async () => {
    const language = vi
      .spyOn(navigator, 'language', 'get')
      .mockReturnValue('de-DE');
    try {
      renderOffering({ ...empty, options: [liveOption.launcher_id] });
      const amounts = '1.234 CAT for 12.345,678901234567 XCH';
      await screen.findByText(amounts, { exact: false });
      fireEvent.click(screen.getByRole('button', { name: 'Option' }));
      await screen.findByRole('option', { name: /Live option/ });
      expect(screen.getAllByText(amounts, { exact: false })).toHaveLength(2);
    } finally {
      language.mockRestore();
    }
  });

  it('shows requestable tokens a page at a time, held tokens first', async () => {
    const cat = (i: number, balance = '0') =>
      ({
        asset_id: i.toString(16).padStart(64, '0'),
        name: `Token ${i.toString().padStart(3, '0')}`,
        ticker: `T${i}`,
        precision: 3,
        balance,
        selectable_balance: balance,
        visible: true,
      }) as unknown as TokenRecord;
    const cats = Array.from({ length: 120 }, (_, i) => cat(i + 1));
    cats[80] = cat(81, '5000');
    vi.mocked(commands.getAllCats).mockResolvedValue({ cats });

    try {
      renderOffering(empty, '0', false);
      fireEvent.click(screen.getByRole('button', { name: 'Token' }));
      await screen.findByRole('option', { name: /Token 001/ });

      const options = () => screen.getAllByRole('option');
      expect(options()).toHaveLength(50);
      expect(options()[0].textContent).toMatch(/^Chia/);
      expect(options()[1].textContent).toMatch(/Token 081/);

      fireEvent.click(screen.getByRole('button', { name: 'Show more' }));
      expect(options()).toHaveLength(100);
    } finally {
      vi.mocked(commands.getAllCats).mockResolvedValue({ cats: [] });
    }
  });

  it('puts an exact ticker match first', async () => {
    const token = (assetId: string, name: string, ticker: string) =>
      ({
        asset_id: assetId.repeat(64),
        name,
        ticker,
        precision: 3,
        balance: '0',
        selectable_balance: '0',
        visible: true,
      }) as unknown as TokenRecord;
    vi.mocked(commands.getAllCats).mockResolvedValue({
      cats: [
        token('a', 'Another SBX fork', 'SBXX'),
        token('b', 'Spacebucks', 'SBX'),
      ],
    });

    try {
      renderOffering(empty, '0', false);
      fireEvent.click(screen.getByRole('button', { name: 'Token' }));
      fireEvent.change(
        await screen.findByPlaceholderText(
          'Search tokens or paste an asset ID',
        ),
        { target: { value: 'sbx' } },
      );
      await screen.findByRole('option', { name: /Spacebucks/ });
      expect(screen.getAllByRole('option')[0].textContent).toMatch(
        /^Spacebucks/,
      );
    } finally {
      vi.mocked(commands.getAllCats).mockResolvedValue({ cats: [] });
    }
  });
});

describe('AssetSelector row edits', () => {
  it('changes a row to another token and clears its amount', async () => {
    const setAssets = renderOffering(tokens('cat1', '5'));

    fireEvent.click(screen.getByRole('button', { name: 'Change token' }));
    fireEvent.click(await screen.findByRole('option', { name: /^Chia/ }));
    expect(setAssets).toHaveBeenCalledWith(tokens(null, ''));
  });

  it('leaves a row alone when its own token is picked again', async () => {
    const setAssets = renderOffering(tokens('cat1', '5'));

    fireEvent.click(screen.getByRole('button', { name: 'Change token' }));
    fireEvent.click(await screen.findByRole('option', { name: /Cat/ }));
    expect(setAssets).not.toHaveBeenCalled();
  });

  it('flags a requested option ID that is not valid', () => {
    renderSelector({ assets: { ...noAssets, options: ['option1bad'] } });
    expect(screen.getByText("This isn't a valid option ID.")).toBeTruthy();
  });

  it("doesn't flag an empty or valid requested option ID", () => {
    const validId = bech32m.encode(
      'option',
      bech32m.toWords(new Uint8Array(32).fill(3)),
    );
    renderSelector({ assets: { ...noAssets, options: ['', validId] } });
    expect(screen.queryByText("This isn't a valid option ID.")).toBeNull();
  });

  it('stores a pasted option ID without surrounding whitespace', () => {
    const setAssets = renderSelector({
      assets: { ...noAssets, options: [''] },
    });

    fireEvent.change(screen.getByLabelText('Option ID'), {
      target: { value: ' option1example ' },
    });
    expect(setAssets).toHaveBeenCalledWith({
      ...noAssets,
      options: ['option1example'],
    });
  });
});

describe('AssetSelector price', () => {
  const control = (overrides: Partial<SwapPriceControl>): SwapPriceControl => ({
    byPrice: false,
    value: '',
    unit: 'XCH per CAT',
    amountsPrice: null,
    priceAmount: null,
    setByPrice: vi.fn(),
    setValue: vi.fn(),
    flip: vi.fn(),
    ...overrides,
  });

  it('shows the price the amounts give and switches to entering one', () => {
    const priceControl = control({ amountsPrice: '1.2 XCH per CAT' });
    renderSelector({ assets: tokens(null, '33.6'), priceControl });

    expect(screen.getByText('1.2 XCH per CAT')).toBeTruthy();
    expect(screen.getByLabelText('Amount')).toHaveProperty('value', '33.6');

    fireEvent.click(screen.getByRole('button', { name: 'Price' }));
    expect(priceControl.setByPrice).toHaveBeenCalledWith(true);
  });

  it('enters a price in place of the amount', () => {
    const priceControl = control({
      byPrice: true,
      value: '1.2',
      priceAmount: '33.6 XCH',
    });
    const setAssets = renderSelector({
      assets: tokens(null, '33.6'),
      priceControl,
    });

    expect(screen.getByText('= 33.6 XCH')).toBeTruthy();
    expect(screen.queryByLabelText('Amount')).toBeNull();
    const input = screen.getByLabelText('Price');
    expect(input).toHaveProperty('value', '1.2');

    fireEvent.blur(input);
    expect(priceControl.setValue).not.toHaveBeenCalled();

    fireEvent.change(input, { target: { value: '1.3' } });
    expect(priceControl.setValue).toHaveBeenCalledWith('1.3');
    expect(setAssets).not.toHaveBeenCalled();

    fireEvent.click(
      screen.getByRole('button', {
        name: 'Price in XCH per CAT. Enter it the other way round',
      }),
    );
    expect(priceControl.flip).toHaveBeenCalled();
  });

  it('leaves rows alone when there is more than one token', () => {
    renderSelector({
      assets: {
        ...noAssets,
        tokens: [
          { asset_id: null, amount: '1' },
          { asset_id: 'cat1', amount: '2' },
        ],
      },
      priceControl: control({ amountsPrice: '1.2 XCH per CAT' }),
    });
    expect(screen.queryByText('1.2 XCH per CAT')).toBeNull();
  });
});
