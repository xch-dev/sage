# Sage AppsLaunchpad — Quick Start (WIP)

This is the fastest way to get a basic Sage App running.

> ⚠️ WIP: APIs are mostly stable, but expect small changes.

---

## 1. Install SDK

Right now the SDK is local:

```json
{
  "dependencies": {
    "sage-app-sdk": "file:../sage/packages/sage-app-sdk"
  }
}
```

Then:

```bash
npm install
```

---

## 2. Create `sage-manifest.json`

Copy the template from the example app:
https://github.com/Hadamcik/sage-permission-probe

Place it in your project root:

```
sage-manifest.json
```

Edit:

- app name
- permissions (capabilities)
- entry point

---

## 3. Build your app

Typical frontend build:

```bash
npm run build
```

Output should go to:

```
./dist
```

---

## 4. Finalize manifest

Generate the final manifest used by Sage:

```json
{
  "scripts": {
    "sage:finalize": "sage-app finalize-manifest --source ./sage-manifest.json --dist ./dist"
  }
}
```

Run:

```bash
npm run sage:finalize
```

To omit files that are not individually downloadable from the deployed app URL, add
repeatable `--exclude <glob>` options to the finalize command. For example, a
Cloudflare Pages deployment can omit its control files along with source maps:

```json
{
  "scripts": {
    "sage:finalize": "sage-app finalize-manifest --source ./sage-manifest.json --dist ./dist --exclude _headers --exclude _redirects --exclude \"**/*.map\""
  }
}
```

There are no default exclusions, and the CLI options are not copied to the finalized
manifest.

---

## 5. Load into Sage

Install into Sage using URL where your app is running and final `/sage-manifest.json` is accessible.

---

## Access levels

The user can give an app an access level, **Read only** or **Transact**, instead of choosing its wallet permissions one by one.

- Picking a level gives the app the wallet capabilities in its manifest that the level includes, and nothing it didn't ask for. If the manifest requires one the level leaves out, the user can't pick that level.
- **Read only** includes the wallet capabilities that only read, except `wallet.get_secret_key`. **Transact** adds `wallet.send_xch`, `wallet.sign_message`, `wallet.sign_coin_spends`, `wallet.create_offer`, `wallet.send_transaction` and `wallet.resolve_handle`. No level includes `wallet.get_secret_key` or `wallet.send_xch_auto_submit`.
- Other capabilities, such as `wallet.listen_selected_wallet_changed`, and websites are still the user's individual choices.
- While a level is set, requests for more capabilities or websites fail with `permission_denied`. Asking for something already granted still succeeds. Check what you have with `app.getCapabilities`, and don't ask again.
- An update that requires a user-grantable wallet capability the app doesn't have waits until the user has reviewed it, even if the level includes that capability. If the level leaves it out, the user has to choose the app's access again. Price lookup (`wallet.get_xch_usd_price`) is included automatically when required.
- An optional capability that's new in an update isn't added while the level stays the same, even if the level includes it. The user can allow it in the app's access settings. If the update makes the user choose the app's access again, a level they pick then includes it, and the review lists it.

## Capabilities & API

Available capabilities and bridge methods:

- `docs/generated/user-*.md`

These define:

- what your app can request
- what the bridge allows you to do

---

## Example App

Full working example:

https://github.com/Hadamcik/sage-permission-probe

---

## Feedback

This is early — if something is confusing, missing, or breaks:
open an issue or reach out.
