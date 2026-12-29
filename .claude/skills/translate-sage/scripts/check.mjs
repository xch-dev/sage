import { createCompiledCatalog } from '@lingui/cli/api';
import { readFileSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';
import config from '../../../../lingui.config.js';

// Shared names, technical terms and words that are correct in both languages.
// Review additions individually. A missing translation must never qualify.
const shared = ['Chia', 'Dexie', 'JSON', 'NFT', 'WalletConnect'];
const identical = {
  'de-DE': [
    '@{name} ({label})',
    'Agent',
    'App',
    'Apps',
    'Asset',
    'Assets',
    'Backend',
    'Block {height}',
    'Client',
    'Cold Wallets',
    'Details',
    'Emoji',
    'ID: {cardId}',
    'Index',
    'Name',
    'NFTs',
    'Normal',
    'OK',
    'Option',
    'Peers',
    'Port',
    'Port:',
    'Standard',
    'Status',
    'Status: {offerStatus}',
    'Symbol',
    'Token',
    'Updates',
    'URL',
    'Version',
    'Wallet',
    'Wallet {fingerprint}',
    'Wallets',
  ],
  'es-MX': [
    '@{name} ({label})',
    'Backend',
    'Emoji',
    'General',
    'ID: {cardId}',
    'NFTs',
    'No',
    'Normal',
    'Revocable',
    'Token',
    'Tokens',
    'Total:',
    'Total: {total}',
    'URL',
  ],
  'zh-CN': ['NFT ID', 'WalletConnect URI'],
};

function fail(locale, key, problem) {
  console.error(`${locale} ${key}: ${problem}`);
  process.exitCode = 1;
}

// Compare Lingui's compiled arguments in each ICU branch. Translators can
// reorder arguments and components, but cannot drop a count or swap branches.
function signature(tokens) {
  const parts = [];
  const tags = [];
  const add = (value) => parts.push(JSON.stringify([tags, value]));
  for (const token of tokens) {
    if (typeof token === 'string') {
      if (token === '#') add('#');
      for (const [tag, close, id, self] of token.matchAll(
        /<(\/?)(\d+)\s*(\/?)>/g,
      )) {
        if (close && tags.pop() !== id) throw new Error(`Unexpected ${tag}`);
        if (!close) {
          add(tag);
          if (!self) tags.push(id);
        }
      }
      continue;
    }
    const [name, kind, options] = token;
    if (['plural', 'selectordinal', 'select'].includes(kind)) {
      const cases = Object.keys(options)
        .sort()
        .map((key) => [
          key,
          key === 'offset' ? options[key] : signature(options[key]),
        ]);
      add([name, kind, cases]);
    } else {
      add(token);
    }
  }
  if (tags.length) throw new Error(`Unclosed tag <${tags.at(-1)}>`);
  return parts.sort();
}

function load(locale) {
  const path = config.catalogs[0].path.replace('{locale}', locale) + '.po';
  const raw = readFileSync(path, 'utf8');
  const catalog = config.format.parse(raw);
  const messages = {};
  for (const [id, entry] of Object.entries(catalog)) {
    const key = entry.message ?? id;
    if (entry.obsolete || entry.extra.flags.includes('fuzzy')) {
      fail(locale, key, 'obsolete or fuzzy');
    }
    if (!entry.translation.trim()) fail(locale, key, 'empty translation');
    if (!entry.message && id === entry.translation)
      fail(locale, key, 'explicit ID used as text');
    messages[id] = entry.translation;
  }
  const { source, errors } = createCompiledCatalog(locale, messages, {
    namespace: 'json',
    strict: true,
  });
  for (const { id, error } of errors) fail(locale, id, error.message);
  return { text: messages, compiled: JSON.parse(source).messages };
}

const { text, compiled: source } = load(config.sourceLocale);
for (const locale of config.locales) {
  if (locale === config.sourceLocale) continue;
  const { compiled: target } = load(locale);
  const allowed = new Set([...shared, ...(identical[locale] ?? [])]);
  let matches = 0;
  for (const id of new Set([...Object.keys(source), ...Object.keys(target)])) {
    if (!source[id] || !target[id]) {
      fail(locale, id, 'missing or extra message');
      continue;
    }
    const key = text[id];
    try {
      if (!isDeepStrictEqual(signature(source[id]), signature(target[id]))) {
        fail(locale, key, 'different arguments, ICU branches, counts or tags');
      }
    } catch (error) {
      fail(locale, key, error.message);
    }
    if (isDeepStrictEqual(source[id], target[id])) {
      if (!allowed.has(key)) fail(locale, key, 'unreviewed English copy');
      matches++;
    }
  }
  console.log(
    `${locale}: ${Object.keys(target).length} messages, ${matches} unchanged from English`,
  );
}
