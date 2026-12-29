import { strict as assert } from 'node:assert';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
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
      [count, '{n, plural, one {# moneda} other {# monedas}}'],
      ['summary', 'A <1>{name}</1> enviar <0>{amount}</0>'],
    ]
      .map(([id, translation]) => {
        const explicit = id === 'summary';
        const english = explicit ? summary : id;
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

  writeFileSync(
    join(cwd, 'src/locales/es-MX/messages.po'),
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
