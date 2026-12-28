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

With permission, your app can look up names and tickers saved in the selected
wallet, including the user's edits and labels for hidden tokens.

For optional access, add `wallet.get_token_names` to
`permissions.capabilities.optional` and `app.request_permission_grants` to
`permissions.capabilities.required` in your manifest. Request access when the
user chooses to show names. If they decline, keep showing asset IDs.

```ts
async function showTokenNames(catAssetId: string) {
  try {
    await client.app.requestPermissionGrants({
      capabilities: ['wallet.get_token_names'],
    });
  } catch {
    return [catAssetId, 'XCH'];
  }

  const { results } = await client.wallet.getTokenNames({
    assetIds: [catAssetId, null],
  });
  return results.map(
    ({ name, ticker, assetId }) => name ?? ticker ?? assetId ?? 'XCH',
  );
}
```

If names are essential, make `wallet.get_token_names` required instead. Sage
asks at installation and you can skip the call to `requestPermissionGrants`.

Pass up to 1,000 IDs per call. Use a nonzero 64-digit hex ID for a CAT and
`null` for XCH. Filter out `nft1…`, `did:chia:1…` and `option1…` addresses first.
One invalid ID rejects the whole request. Results follow the request order,
including duplicates. A valid hash with no matching token has a `null` name
and ticker.

Read again after a wallet switch or rename to get the current labels. Treat
labels as display text and identify tokens by asset ID, since names and tickers
can change or repeat.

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
