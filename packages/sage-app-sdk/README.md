# `sage-app-sdk`

TypeScript SDK for building apps that run inside [Sage Wallet](https://github.com/xch-dev/sage).

> Sage Apps are a work in progress. APIs are mostly stable, but minor changes may still occur.

## Install

```sh
npm install sage-app-sdk
```

## Use the Sage client

```ts
import { getSageClient } from 'sage-app-sdk';

const client = await getSageClient();
```

The SDK also provides Sage runtime integration, generated bridge types, lifecycle hooks, and theme utilities.

## Read token names

Add `wallet.get_token_names` to `permissions.capabilities.optional` in your
manifest, or to `permissions.capabilities.required` if your app needs it to run.
Once the user grants access, you can read the selected wallet's saved names and
tickers, including edits the user made in Sage.

```ts
const { results } = await client.wallet.getTokenNames({
  assetIds: [catAssetId, null],
});
const labels = results.map(
  ({ name, ticker, assetId }) => name ?? ticker ?? assetId ?? 'XCH',
);
```

Pass up to 1,000 IDs per call. Use 64 hex digits for a CAT and `null` for XCH.
Results follow the request order. Unknown IDs and non-token assets have a `null`
name and ticker. This permission only lets you look up labels for IDs you supply.
Read again after a wallet switch or rename to get the current labels. Use the
asset ID to identify a token because labels can change or repeat.

## Finalize an app manifest

The package installs the `sage-app` command. Add a script to your app:

```json
{
  "scripts": {
    "sage:finalize": "sage-app finalize-manifest --source ./sage-manifest.json --dist ./dist"
  }
}
```

Build the app, then run:

```sh
npm run sage:finalize
```

This validates the source manifest, including any donation address, and writes the
finalized `sage-manifest.json` into the app's distribution directory.

### Exclude deployment-only files

Every file in the finalized manifest must be downloadable from the deployed app URL
with exactly the declared size and SHA-256 hash. Pass `--exclude <glob>` for files
that should not be part of a particular deployment's downloadable app snapshot. The
option can be repeated for multiple globs:

```json
{
  "scripts": {
    "sage:finalize": "sage-app finalize-manifest --source ./sage-manifest.json --dist ./dist --exclude _headers --exclude _redirects --exclude \"**/*.map\""
  }
}
```

There are no default exclusions. Paths use `/` separators and are relative to the
distribution directory. Exclusion options only control generation and are not
written to the finalized manifest.

## License

[Apache-2.0](https://github.com/xch-dev/sage/blob/main/LICENSE)
