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

await writeFile(file, spec);
