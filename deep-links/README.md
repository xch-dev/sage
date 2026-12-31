# Deep Linking in Sage

Sage supports custom URL scheme deep linking via the `sage:` protocol. When a `sage:` URL is opened, the app will launch (or come to focus if already running) and navigate to the appropriate screen.

## URL Formats

Every link names the action it requests, followed by named query parameters:

```
sage:<action>?<param>=<value>&...
```

`sage://<action>?...` is accepted as well, and both the scheme and the action are case-insensitive. Sage asks before opening a link from outside, as [Links inside Sage](#links-inside-sage) explains. There are no positional payloads: a link without an action (such as a bare `sage:offer1...` or `sage:xch1...`) is rejected.

| Outcome                                                          | What the user sees                       |
| ---------------------------------------------------------------- | ---------------------------------------- |
| Unknown action                                                   | `Unsupported deep link action: <action>` |
| No action, or a required parameter missing or invalid            | `Invalid deep link`                      |
| `asset_id` is malformed                                          | `Invalid deep link`                      |
| Another optional parameter is invalid (e.g. a non-numeric `fee`) | The parameter is ignored                 |

### `take_offer`: view and take an offer

```
sage:take_offer?offer=<offer_string>[&fee=<fee_in_mojos>]
sage:take_offer?url=<offer_url>[&fee=<fee_in_mojos>]
```

Opens the offer view. Exactly one of `offer` or `url` is required. Builds without offers, such as the iOS App Store one, show `Offers aren't available in this version of Sage` instead.

| Parameter | Required       | Description                                                                                                 |
| --------- | -------------- | ----------------------------------------------------------------------------------------------------------- |
| `offer`   | One of the two | A Chia offer string starting with `offer1`, or `partial1` for a partial offer (at most 15,000 characters)   |
| `url`     | One of the two | An `https://` offer page on `dexie.space`, `offerco.de` or `chia-offer.com`; Sage fetches the offer from it |
| `fee`     | No             | Network fee in mojos to prepopulate when taking the offer                                                   |

The `url` form keeps links short for large offers. Its query string and fragment are dropped, and the offer id is read from the last path segment. Remember to percent-encode it as a parameter value.

All three marketplaces are mainnet-only, so a `url` link opened with a testnet (or custom network) wallet shows `This offer link is for mainnet; your wallet is on <prefix>` instead of a failed fetch. Raw offer strings don't record a network, so they can't be checked up front.

**Examples:**

```bash
sage:take_offer?offer=offer1qqr83wcuu2rykcmqvpsxvgqq...

# With a pre-filled fee (1 million mojos = 0.000001 XCH)
sage:take_offer?offer=offer1qqr83wcuu2rykcmqvpsxvgqq...&fee=1000000

# By reference
sage:take_offer?url=https%3A%2F%2Fdexie.space%2Foffers%2F<offer_id>
```

### `send`: send XCH or a CAT

```
sage:send?address=<address>[&amount=<amount_in_mojos>][&fee=<fee_in_mojos>][&memos=<memo_text>][&asset_id=<cat_asset_id>]
```

Opens the send screen with pre-filled values.

| Parameter  | Required | Description                                                                                                                                            |
| ---------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `address`  | Yes      | The destination address (xch1... or txch1...)                                                                                                          |
| `amount`   | No       | Amount to send in mojos (1 XCH = 1,000,000,000,000 mojos)                                                                                              |
| `fee`      | No       | Transaction fee in mojos                                                                                                                               |
| `memos`    | No       | Memo text to attach to the transaction (at most 1,000 characters)                                                                                      |
| `asset_id` | No       | 64-char hex CAT asset id. Omit to send XCH/TXCH (network-dependent). A malformed one makes the whole link invalid, so it never turns into an XCH send. |

If `address` belongs to a different network than the active wallet (for example a `txch1...` address while on mainnet), the app shows an error toast naming both networks instead of navigating.

If `asset_id` is present but the asset isn't held by the current wallet, the app shows an error toast (including the asset id) instead of navigating to the send screen.

**Examples:**

```bash
sage:send?address=xch1abc123...&amount=1000000000000&fee=1000000&memos=Payment%20for%20services

# Send a CAT instead of XCH
sage:send?address=xch1abc123...&amount=1000000000000&asset_id=db1a9020d48d9d4ad22631b66ab4b9ebd3637ef7758ad38881348c5d24c38f20
```

### `install_app`: install a Sage app

```
sage:install_app?url=<app_url>
```

Opens the Apps page with the installer showing and the URL field prefilled. Nothing is fetched until the user chooses to review the app, and installing still goes through the normal review and permissions screens. Not available on iOS or Android, where Sage apps aren't supported. If the installer is already open, the link leaves it as it is and shows "The app installer is already open".

| Parameter | Required | Description                                                                                                                   |
| --------- | -------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `url`     | Yes      | `https://` URL of the app. Its query string and fragment are dropped; a URL containing credentials (`user@host`) is rejected. |

```
sage:install_app?url=https://xch.place
```

### `connect`: connect a site with WalletConnect

```
sage:connect?uri=<percent-encoded wc: URI>
```

Starts pairing with a site, for an "Open in Sage" button beside its WalletConnect QR code. Sage asks "Open this link?" first, and nothing reaches WalletConnect until the user agrees. The site's request then opens Sage's usual connection dialog, which shows who is asking. The site gets no access unless the user approves that too.

| Parameter | Required | Description                                                                                |
| --------- | -------- | ------------------------------------------------------------------------------------------ |
| `uri`     | Yes      | A WalletConnect v2 pairing URI, percent-encoded. At most 2,048 characters before encoding. |

The URI must have the form `wc:<topic>@2?relay-protocol=irn&symKey=<key>`, where the topic and key are 64 lowercase hex digits each. `expiryTimestamp` is optional, but a malformed one makes the link invalid. Other parameters are ignored. It has its own `?` and `&`, so it must be encoded as a whole, or the link is invalid:

```js
const { uri } = await signClient.connect({ optionalNamespaces });
link.href = `sage:connect?uri=${encodeURIComponent(uri)}`;
```

```html
<a
  href="sage:connect?uri=wc%3A7f6e...%402%3Frelay-protocol%3Dirn%26symKey%3D587d..."
  >Open in Sage</a
>
```

The URI holds a secret, so Sage doesn't show it. Sage doesn't register the `wc:` scheme, which several wallets can claim.

| Case                                            | What the user sees                                                                                                                          |
| ----------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| `expiryTimestamp` has passed                    | `This connection link has expired. Get a new one from the site`                                                                             |
| Another connection is in progress               | `Sage is already connecting to a site`                                                                                                      |
| Within 10 seconds of canceling a `connect` link | `You just canceled a connection link. Wait 10 seconds, then retry`. Each link restarts the wait. Scanned and pasted links aren't held back. |
| The URI was already used to connect             | An error asking for a new link                                                                                                              |
| No request arrives within 30 seconds            | An error saying so. A request that comes later is refused                                                                                   |

## Links inside Sage

- **Confirmation:** a link from outside Sage, such as from a web page, shows its address, offer or app (but not a `connect` link's secret) and asks "Open this link?" first. A second link that arrives meanwhile is ignored. Opening any but a `connect` link replaces the current page, and an offer can load images from addresses its maker chose, which reveals the user's IP address. A link scanned or pasted in Sage opens straight away if it's what the page is for: a `send` link on the send page, a `take_offer` link on the offers pages, or a `connect` link in the connection settings. Any other asks too.
- **Notice:** pages opened by a `send` or `take_offer` link show an "Opened from a link" notice, so prefilled details aren't mistaken for the user's own.
- **Scanning and pasting:** a `sage:` link scanned from a QR code, read from an image, or pasted with a field's paste button is handled like any other link, rather than being put into the field. That lets one QR code work with a phone camera and with Sage's own scanner.
- **Copy Sage link:** the Receive dialog has a "Copy Sage link" button that builds `sage:send?address=<receive address>` (plus `asset_id` for a CAT). The saved-offer menu has "Copy Sage link" for `sage:take_offer?offer=...`, disabled when the offer is too large for a link.

## Separators

Separate parameters with a plain `&` and percent-encode the values, as in any URL. An `&` inside a memo is written `%26`:

```
sage:send?address=xch1abc...&amount=1000000000000&fee=1000000&memos=salt%26pepper
```

## Multiple instances (`SAGE_ROOT`)

Without `SAGE_ROOT`, a second launch of Sage on Windows, Linux or macOS exits and hands its arguments, including any link, to the running instance, which comes to the front. That's how a link reaches an already-running Sage on Windows and Linux.

That lock is keyed on the app identifier rather than the root, so it's skipped when `SAGE_ROOT` points anywhere but the default root, and instances using different roots can still run side by side. Debug builds share the installed app's identifier. On macOS they skip the lock, so one started beside the installed Sage says that Sage is already running instead of quitting silently. On Windows and Linux they keep it, since links need it, and log a line at startup saying so. Set `SAGE_ROOT` to run a debug build beside the installed app.

Links opened by the OS don't carry `SAGE_ROOT`:

- **Windows and Linux:** a link starts a process with the default root. It's handed to the default-root instance if one is running; otherwise it starts one. An instance using a custom root only gets a link it was launched with, e.g. `SAGE_ROOT=... sage "sage:send?address=..."`.
- **macOS:** links go to the installed bundle through Launch Services, which picks a running copy of the bundle. Which root it uses isn't something Sage controls.

Links scanned or pasted inside Sage open in that window, whatever its root.

## Platform-Specific Information

### macOS

#### Registration

The `sage:` URL scheme is automatically registered in the app's `Info.plist` during the build process. The Tauri bundler writes the `CFBundleURLTypes` entries from `plugins.deep-link.desktop.schemes` in `tauri.conf.json`.

#### Testing

1. **Build the app:**

   ```bash
   pnpm tauri build
   ```

2. **Install the app:**
   - Copy `src-tauri/target/release/bundle/macos/Sage.app` to `/Applications`
   - Or open the `.dmg` installer and drag to Applications

3. **Test the deep link:**

   ```bash
   open "sage:take_offer?offer=offer1qqr83wcuu..."
   ```

#### Local build + test workflow (this directory)

This directory has a helper script for exercising the scheme handler end to end on macOS without a full release build:

- **[`build-test.sh`](build-test.sh)** — builds the app (frontend + builtin apps + debug Tauri bundle). Self-locates the repo root from the script's own path, so it can be run from anywhere.
  - `./deep-links/build-test.sh` — build only (default). Use this to typecheck/compile after code changes without touching your installed `/Applications/Sage.app` or re-registering the URL scheme.
  - `./deep-links/build-test.sh --full` — also installs the freshly built app to `/Applications` (asking first if that replaces an existing `Sage.app`) and launches it once so macOS (re-)registers the `sage:` scheme.

Typical loop while iterating on deep-link code:

```bash
# 1. Make changes under src/lib/deepLink.ts, src/hooks/useDeepLink.ts, etc.

# 2. Rebuild and reinstall the app, registering the sage: scheme
./deep-links/build-test.sh --full

# 3. Quit Sage completely (Cmd+Q) if you want to test a cold launch via deep link,
#    or leave it running to test the already-running path.

# 4. Open a link
open "sage:send?address=xch1abc..."
```

Notes:

- `export SDKROOT="$(xcrun --show-sdk-path)"` is required for `cargo`/Tauri builds on macOS and is set automatically by the script.
- macOS only honors `sage:` links from the bundled `/Applications` build, never from `pnpm tauri dev` — see [Development Limitations](#development-limitations) below.
- On a cold launch (app not already running), the initial deep link URL can arrive before the wallet has finished loading. The app holds the link until the initial wallet lookup settles before deciding whether to show "Please log into a wallet first"; if you see that error with a wallet configured, the wallet lookup itself failed.

#### Development Limitations

Deep links do **not** work during development with `pnpm tauri dev` on macOS. The app must be bundled and installed in `/Applications` for deep links to be recognized by the system.

---

### Windows

#### Registration

The URL scheme is registered in the Windows Registry during app installation. The Tauri installer (`.msi` or `.exe`) handles this automatically.

Registry entries are created at:

- `HKEY_CURRENT_USER\Software\Classes\sage`
- Or `HKEY_LOCAL_MACHINE\Software\Classes\sage` (for all users)

#### Testing

1. **Build the app:**

   ```bash
   pnpm tauri build
   ```

2. **Install the app:**
   - Run the generated installer from `src-tauri/target/release/bundle/msi/` or `src-tauri/target/release/bundle/nsis/`

3. **Test the deep link:**

   ```cmd
   start sage:take_offer?offer=offer1qqr83wcuu...
   ```

   Or open the URL in a web browser.

#### Development Testing

Debug builds register the URL scheme for the current user at startup (`register_all()` in `src-tauri/src/lib.rs`), so links open the most recently launched debug build. No elevated permissions are needed. Release builds rely on the installer's registration, so after testing a debug build, delete `HKEY_CURRENT_USER\Software\Classes\sage` (or reinstall) to hand links back to the installed app.

---

### Linux

#### Registration

On Linux, the URL scheme is registered via a `.desktop` file that includes `MimeType=x-scheme-handler/sage`. This is handled automatically when:

- Installing the `.deb` or `.rpm` package
- Using an AppImage with an AppImage launcher
- Running an AppImage directly: Sage registers itself as the handler for the current user at startup

#### Testing

1. **Build the app:**

   ```bash
   pnpm tauri build
   ```

2. **Install the app:**
   - For `.deb`: `sudo dpkg -i src-tauri/target/release/bundle/deb/sage_*.deb`
   - For AppImage: Use an AppImage launcher like [AppImageLauncher](https://github.com/TheAssassin/AppImageLauncher)

3. **Test the deep link:**

   ```bash
   xdg-open "sage:take_offer?offer=offer1qqr83wcuu..."
   ```

#### Development Testing

Debug builds register themselves as the scheme handler at startup (`register_all()` in `src-tauri/src/lib.rs`), so links open the most recently launched debug build. Installed release builds rely on the package's `.desktop` file instead, so after testing a debug build, hand links back to the installed app with `xdg-mime default <its .desktop file> x-scheme-handler/sage` (the package installs it under `/usr/share/applications/`). To register a handler by hand, create a `.desktop` file and use `xdg-mime`:

```bash
# Create a desktop entry (replace paths appropriately)
cat > ~/.local/share/applications/sage-dev.desktop << EOF
[Desktop Entry]
Name=Sage (Dev)
Exec=/path/to/sage %u
Type=Application
MimeType=x-scheme-handler/sage;
EOF

# Register the handler
xdg-mime default sage-dev.desktop x-scheme-handler/sage
```

---

### iOS

#### Registration

The URL scheme is automatically configured in the app's `Info.plist` during the build process. The Tauri plugin generates the necessary `CFBundleURLTypes` entries.

#### Testing

1. **Build for iOS:**

   ```bash
   pnpm tauri ios build
   ```

2. **Install on device/simulator:**
   - Use Xcode to install on a physical device or simulator
   - Or use TestFlight for distribution

3. **Test the deep link:**
   - Open Safari and navigate to `sage:take_offer?offer=offer1qqr83wcuu...`
   - Or use the command line on a simulator:

     ```bash
     xcrun simctl openurl booted "sage:take_offer?offer=offer1qqr83wcuu..."
     ```

#### Development Testing

For iOS development, you can test on the simulator or a physical device connected via Xcode. Deep links work in development builds but require the app to be properly signed.

---

### Android

#### Registration

The URL scheme is automatically registered in the app's `AndroidManifest.xml` during the build process. The Tauri plugin adds the necessary `<intent-filter>` with the `sage` scheme.

The generated manifest includes:

```xml
<intent-filter>
    <action android:name="android.intent.action.VIEW" />
    <category android:name="android.intent.category.DEFAULT" />
    <category android:name="android.intent.category.BROWSABLE" />
    <data android:scheme="sage" />
</intent-filter>
```

#### Testing

1. **Build for Android:**

   ```bash
   pnpm tauri android build
   ```

2. **Install on device/emulator:**

   ```bash
   adb install src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk
   ```

3. **Test the deep link:**

   ```bash
   # Offer link
   adb shell am start -a android.intent.action.VIEW -d "sage:take_offer?offer=offer1qqr83wcuu..."

   # Address link with parameters (quoted twice, see below)
   adb shell "am start -a android.intent.action.VIEW -d 'sage:send?address=xch1abc...&amount=1000000000000&fee=1000000&memos=hello'"
   ```

#### Development Testing

For Android development, you can test on an emulator or physical device:

```bash
# Start the dev server and build
pnpm tauri android dev

# In another terminal, trigger the deep link
adb shell am start -a android.intent.action.VIEW -d "sage:take_offer?offer=offer1qqr83wcuu..."
```

#### Quoting links for `adb shell`

`adb shell` runs its command through the device's own shell, where an unquoted `&` ends the command. Put the whole `am start` command in double quotes and the link in single quotes, as above, or only the first parameter arrives. Links tapped in an app or browser aren't affected.

---

## Configuration

The deep link configuration is located in `src-tauri/tauri.conf.json`:

```json
{
  "plugins": {
    "deep-link": {
      "desktop": {
        "schemes": ["sage"]
      },
      "mobile": [
        {
          "scheme": ["sage"],
          "appLink": false
        }
      ]
    }
  }
}
```

- **desktop.schemes**: List of URL schemes for desktop platforms (macOS, Windows, Linux)
- **mobile**: Configuration for mobile platforms (iOS, Android)
  - **scheme**: List of URL schemes
  - **appLink**: Set to `false` for custom schemes (no domain verification required)

## Permissions

The following capabilities are required:

### Desktop (`src-tauri/capabilities/sage-desktop.json`)

```json
{
  "permissions": ["deep-link:default"]
}
```

### Mobile (`src-tauri/capabilities/sage-mobile.json`)

```json
{
  "permissions": ["deep-link:default"]
}
```

## Troubleshooting

### Deep link not working on macOS

- Ensure the app is installed in `/Applications`
- Verify the app was built with `pnpm tauri build`, not running in dev mode
- Check Console.app for any launch services errors

### Deep link not working on Windows

- Verify the app was installed via the MSI or NSIS installer
- Check the Windows Registry for the `sage` scheme under `HKEY_CURRENT_USER\Software\Classes`
- Try restarting Windows Explorer

### Deep link not working on Linux

- Ensure you installed the `.deb` or `.rpm` package, or have launched the AppImage at least once
- Verify the MIME type is registered: `xdg-mime query default x-scheme-handler/sage`
- Check that the `.desktop` file it names exists: under `/usr/share/applications/` for a package, or `~/.local/share/applications/` for an AppImage or debug build

### Deep link not working on iOS

- Verify the app is properly signed
- Check that the Info.plist contains the URL scheme
- Review device logs in Xcode for any errors

### Deep link not working on Android

- Verify the AndroidManifest.xml contains the intent filter
- Check `adb logcat` for any activity resolution errors
- Ensure no other app has registered the same scheme

### Query parameters missing when testing with `adb`

If only the first parameter arrives, the device's shell cut the link at the first `&`. See [Quoting links for `adb shell`](#quoting-links-for-adb-shell).

## References

- [Tauri Deep Linking Plugin Documentation](https://v2.tauri.app/plugin/deep-linking/)
- [Tauri Deep Link Plugin API Reference](https://v2.tauri.app/reference/javascript/deep-link/)
- [Apple URL Scheme Documentation](https://developer.apple.com/documentation/xcode/defining-a-custom-url-scheme-for-your-app)
- [Android Deep Links Documentation](https://developer.android.com/training/app-links/deep-linking)
