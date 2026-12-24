// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render } from '@testing-library/react';
import { WalletIcon } from 'lucide-react';
import { readdirSync, readFileSync } from 'node:fs';
import type { ReactElement } from 'react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ChoiceRow } from './PageLayout';
import { WalletCard } from './WalletCard';

vi.mock('@/bindings', () => ({ commands: {} }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/hooks/useBiometric', () => ({ useBiometric: () => ({}) }));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => ({}) }));
vi.mock('@/state', () => ({}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('./EmojiPicker', () => ({ EmojiPicker: () => null }));
vi.mock('./dialogs/ResyncDialog', () => ({ ResyncDialog: () => null }));
vi.mock('./dialogs/MigrationDialog', () => ({ MigrationDialog: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(cleanup);

type Color = [red: number, green: number, blue: number, alpha: number];

interface Theme {
  name: string;
  inherits?: 'light' | 'dark';
  mostLike: 'light' | 'dark';
  colors: Record<string, string>;
}

const readTheme = (path: string): Theme =>
  JSON.parse(readFileSync(path, 'utf8'));
const BASE = {
  light: readTheme('node_modules/theme-o-rama/dist/light.json'),
  dark: readTheme('node_modules/theme-o-rama/dist/dark.json'),
};
const THEMES = [
  ...Object.values(BASE),
  ...readdirSync('src/themes').map((name) =>
    readTheme(`src/themes/${name}/theme.json`),
  ),
];

function parse(color: string): Color {
  if (color === 'transparent') return [0, 0, 0, 0];
  if (color.startsWith('#')) {
    const [red, green, blue] = [1, 3, 5].map((at) =>
      parseInt(color.slice(at, at + 2), 16),
    );
    return [red, green, blue, 1];
  }
  const [a, b, c, alpha = 1] = (color.match(/[\d.]+/g) ?? []).map(Number);
  if (color.startsWith('rgb')) return [a, b, c, alpha];
  if (!color.startsWith('hsl')) throw new Error(`Can't read ${color}`);
  const channel = (offset: number) => {
    const k = (offset + a / 30) % 12;
    const chroma = (b / 100) * Math.min(c / 100, 1 - c / 100);
    return 255 * (c / 100 - chroma * Math.max(-1, Math.min(k - 3, 9 - k, 1)));
  };
  return [channel(0), channel(8), channel(4), alpha];
}

function over([r, g, b, alpha]: Color, under: Color): Color {
  const mix = (top: number, bottom: number) =>
    top * alpha + bottom * (1 - alpha);
  return [mix(r, under[0]), mix(g, under[1]), mix(b, under[2]), 1];
}

function luminance([red, green, blue]: Color) {
  const [r, g, b] = [red, green, blue].map((value) =>
    value / 255 <= 0.04045
      ? value / 255 / 12.92
      : ((value / 255 + 0.055) / 1.055) ** 2.4,
  );
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: Color, b: Color) {
  const [dark, light] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (light + 0.05) / (dark + 0.05);
}

/** A Tailwind color such as `muted/50`. Background images count as the plain light or dark color. */
function themeColor(theme: Theme, token: string) {
  const [name, opacity = '100'] = token.split('/');
  const key = name.replace(/-(\w)/g, (_, letter) => letter.toUpperCase());
  const color = parse(
    theme.colors[key] ?? BASE[theme.inherits ?? theme.mostLike].colors[key],
  );
  color[3] *= Number(opacity) / 100;
  return color;
}

const ROWS: [string, ReactElement][] = [
  [
    'wallet card',
    <WalletCard
      key='card'
      info={{
        name: 'Savings',
        fingerprint: 1,
        kind: 'bls',
        network_id: 'testnet11',
        emoji: null,
      }}
      keyInfo={null}
      wallets={[]}
      setWallets={vi.fn()}
    />,
  ],
  [
    'choice row',
    <ChoiceRow
      key='row'
      icon={WalletIcon}
      title='Create'
      description='A new wallet'
      onClick={vi.fn()}
    />,
  ],
];

describe.each(ROWS)('a hovered %s', (_, row) => {
  it.each(THEMES.map((theme) => [theme.name, theme] as const))(
    'is readable in the %s theme',
    (_name, theme) => {
      const { container } = render(
        <MemoryRouter>
          <I18nProvider i18n={i18n}>{row}</I18nProvider>
        </MemoryRouter>,
      );
      const html = container.innerHTML;
      const hover = /[ "][^ "]*hover\]?:bg-([\w-]+(?:\/\d+)?)/.exec(
        (container.firstElementChild as HTMLElement).outerHTML,
      );
      if (!hover) throw new Error('Nothing changes on hover');

      const page = over(
        themeColor(theme, 'background'),
        themeColor(BASE[theme.mostLike], 'background'),
      );
      const background = over(themeColor(theme, hover[1]), page);
      for (const text of [
        'foreground',
        'card-foreground',
        'muted-foreground',
      ]) {
        if (text !== 'foreground' && !html.includes(`text-${text}`)) continue;
        expect(
          contrast(over(themeColor(theme, text), background), background),
          text,
        ).toBeGreaterThanOrEqual(4.5);
      }
    },
  );
});
