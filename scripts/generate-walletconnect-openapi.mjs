import { readFile, writeFile } from 'node:fs/promises';
import { format, resolveConfig } from 'prettier';
import { runnerImport } from 'vite';

const file = 'docs/generated/walletconnect-openapi.json';
const { version } = JSON.parse(
  await readFile('src-tauri/tauri.conf.json', 'utf8'),
);
const {
  module: { walletConnectOpenApi },
} = await runnerImport('./src/walletconnect/openapi.ts', { configFile: false });
const spec = await format(JSON.stringify(walletConnectOpenApi(version)), {
  ...(await resolveConfig(file)),
  filepath: file,
});

if (process.argv.includes('--check')) {
  if ((await readFile(file, 'utf8')) !== spec) {
    throw new Error(
      'WalletConnect reference is stale. Run pnpm generate:walletconnect-openapi and commit the result.',
    );
  }
} else {
  await writeFile(file, spec);
}
