import { strict as assert } from 'node:assert';
import { spawnSync } from 'node:child_process';
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import config from '../../../../lingui.config.js';

test('release check compares compiled placeholders and catches fallback before shipping', (t) => {
  const cwd = mkdtempSync(join(tmpdir(), 'sage-translations-'));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const summary = 'Send <0>{amount}</0> to <1>{name}</1>';
  const count = '{n, plural, one {# coin} other {# coins}}';
  const catalog = (source) =>
    [
      ['WalletConnect', 'WalletConnect'],
      ['Send', 'Enviar'],
      ['wallet_label', 'Billetera'],
      [count, '{n, plural, one {# moneda} other {# monedas}}'],
      ['summary', 'A <1>{name}</1> enviar <0>{amount}</0>'],
    ]
      .map(([id, translation]) => {
        const explicit = id === 'summary' || id === 'wallet_label';
        const english =
          id === 'summary' ? summary : id === 'wallet_label' ? 'Wallet' : id;
        return (
          (explicit ? '#. js-lingui-explicit-id\n' : '') +
          `msgid "${id}"\nmsgstr "${source ? english : translation}"\n`
        );
      })
      .join('\n');
  for (const locale of config.locales) {
    const dir = join(cwd, 'src/locales', locale);
    mkdirSync(dir, { recursive: true });
    writeFileSync(
      join(dir, 'messages.po'),
      catalog(locale === config.sourceLocale),
    );
  }
  const check = () =>
    spawnSync(process.execPath, [join(import.meta.dirname, 'check.mjs')], {
      cwd,
      encoding: 'utf8',
    });
  const valid = check();
  assert.equal(valid.status, 0, valid.stderr);

  const spanish = join(cwd, 'src/locales/es-MX/messages.po');
  writeFileSync(
    spanish,
    catalog(false).replace(
      '<1>{name}</1> enviar <0>{amount}</0>',
      '<1>{amount}</1> enviar <0>{name}</0>',
    ),
  );
  const swapped = check();
  assert.equal(swapped.status, 1);
  assert.match(swapped.stderr, /Send <0>.*different arguments/);

  writeFileSync(
    spanish,
    catalog(false)
      .replace('msgid "Send"\nmsgstr "Enviar"\n', '')
      .replace('Billetera', 'wallet_label'),
  );
  const fallback = check();
  assert.equal(fallback.status, 1);
  assert.match(fallback.stderr, /missing or extra message/);
  assert.match(fallback.stderr, /explicit ID used as text/);

  writeFileSync(
    spanish,
    catalog(false)
      .replace('msgid "Send"', '#, fuzzy\nmsgid "Send"')
      .replace('Enviar', 'Send')
      .replace('# monedas', 'monedas')
      .replace('{amount}', '{total}')
      .replace('msgstr "WalletConnect"', 'msgstr " "'),
  );
  const invalid = check();
  assert.equal(invalid.status, 1);
  assert.match(invalid.stderr, /unreviewed English copy/);
  assert.match(invalid.stderr, /obsolete or fuzzy/);
  assert.match(invalid.stderr, /empty translation/);
  assert.match(invalid.stderr, /Send <0>.*different arguments/);
  assert.match(invalid.stderr, /plural.*different arguments/);
});

function translations(locale) {
  const path = config.catalogs[0].path.replace('{locale}', locale) + '.po';
  return Object.values(config.format.parse(readFileSync(path, 'utf8')));
}

test('Chinese contact permissions limit sharing to the user’s own wallets', () => {
  const prompts = translations('zh-CN').filter(({ message }) =>
    message?.startsWith(
      'The site wants to read the contacts in your address book',
    ),
  );
  assert.equal(prompts.length, 2);
  for (const { translation } of prompts) {
    assert.match(translation, /你在此网络上的所有钱包/);
  }
});

test('the Chinese offer type describes eligibility even before the first fill', () => {
  const badge = translations('zh-CN').find(
    ({ message }) => message === 'Partial',
  );
  assert.equal(badge?.translation, '可部分成交');
});

function catalogLabels(locale) {
  return new Map(
    translations(locale).map(({ message, translation }) => [
      message,
      translation,
    ]),
  );
}

test('wallet types and payment preview labels stay distinct', () => {
  for (const locale of config.locales) {
    const labels = catalogLabels(locale);
    assert.notEqual(labels.get('Sending'), labels.get('Submitting'), locale);
    assert.notEqual(
      labels.get('Watch-only wallet'),
      labels.get('Read-only wallet'),
      locale,
    );
  }
});

test('option summaries label the contract terms without promising the seller a payment', () => {
  for (const locale of config.locales) {
    if (locale === config.sourceLocale) continue;
    const labels = catalogLabels(locale);
    const terms = labels.get('{underlying} for {strike}, expires {expires}');
    assert.ok(
      terms.includes(labels.get('Underlying Asset') + ' {underlying}'),
      locale,
    );
    assert.ok(terms.includes(labels.get('Strike Price') + ' {strike}'), locale);
  }
});

test('Chinese pre-signing summaries do not report a completed transaction', () => {
  const previews = translations('zh-CN').filter(
    ({ message }) =>
      message === 'Underlying Asset (Locked)' ||
      /one \{# (claimed coin|clawed back coin|finalized clawback)\}/.test(
        message,
      ),
  );
  assert.equal(previews.length, 4);
  for (const { translation } of previews) {
    assert.doesNotMatch(translation, /已/);
    assert.match(translation, /将/);
  }
});

test('German per-fill fees include executions that take the entire offer', () => {
  const labels = catalogLabels('de-DE');
  assert.equal(labels.get('Fills'), 'Ausführungen');
  assert.equal(labels.get('Partial Fills'), 'Teilausführungen');
  const fees = [...labels].filter(([message]) =>
    /(?:fee per fill|fee of .* for each fill)/i.test(message),
  );
  assert.equal(fees.length, 5);
  for (const [, translation] of fees) {
    assert.match(translation, /(?:pro|jede) Ausführung/);
  }
});
