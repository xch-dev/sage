# Sage 0.14.0 · App Review 5.1.1(v)

[App Review Guidelines 5.1.1(v)](https://developer.apple.com/app-store/review/guidelines/#privacy) and [Apple's deletion guidance](https://developer.apple.com/help/app-review/guideline-reference/5-1-1-account-deletion) require apps offering account creation to make full deletion easy to initiate in the app. Confirmation and authentication are appropriate. Use a real device for the requested recording.

## Draft Notes for Review

Sage is a self-custody wallet. Create Wallet generates a recovery phrase locally. Import Wallet adds an existing wallet to this device. Neither registers a Sage account or creates a server-side user profile. Login opens the selected local wallet.

With a wallet open, select **Settings → Wallet** under the wallet name. The **Delete Wallet** section has a **Logout** button. Logout alone just closes the wallet. On the Wallets screen, tap the three dots on the intended wallet card and select **Delete Wallet**. Check the name and fingerprint. Leave **Also remove its keys from the keychain** on for full local removal. Confirm **Delete Wallet** and authenticate if prompted. Sage shows **Wallet deleted from this device** and removes the card. With the last wallet removed, the welcome screen returns. **Settings → Security** shows the remaining keys.

Sage blocks deletion if a partial offer still holds funds that require its saved terms, even when keeping the key. If a wallet database cannot be checked, deletion also stops.

Successful deletion removes the wallet entry and its local databases across networks. The default also removes its own key from Sage's local keychain. A user can explicitly keep the key. Watch wallets have no signing key. Other wallets, shared contacts, app preferences, external backups and public blockchain history remain. Deleting a wallet does not transfer or unlock funds. Losing the only copy of a key can permanently prevent access.

## Physical recording for the release owner

Use the actual 0.14.0 candidate on a dedicated, clean physical iPad. Record the model, OS and build separately. Do not reinstall over existing data. Stop if any prior wallets or keys appear. Disable notifications, mirroring, cloud recording sync and microphone. Use a new disposable wallet only. Never fund it, connect an app, copy a phrase, open Details or sign anything.

1. Before recording, choose **Settings → Network & Sync → Default Network → testnet11**. Return to welcome. Choose **Create Wallet**, name it **Review Demo**, leave **Save mnemonic** on and tap **Submit**. Recovery words appear automatically on the form. Keep that entire screen off camera. Complete any backup prompts privately. Verify an empty wallet and select **Logout**.
2. Start a continuous physical-device recording on **Wallets**. Show the **Review Demo** card, open its three-dot menu and choose **Login**. Pause on the open wallet. This is the local sign-in step.
3. Select **Settings → Wallet** under **Review Demo**. Pause on **Delete Wallet**. Tap its **Logout** button. Show that the wallet is still listed.
4. Tap the three dots on **Review Demo → Delete Wallet**. Pause on the confirmation, backup warning and enabled key-removal switch. Verify the disposable target again. Tap **Delete Wallet**. Complete any biometric prompt privately. Never film credentials.
5. Hold on the success message and empty welcome screen. Open **Settings → Security** and show **The keychain is empty.** Stop. Review every frame locally. Discard any take containing sensitive material. The release owner must attach or link the verified physical recording in Notes for Review before resubmission.

## Engineering scope

- `src/pages/CreateWallet.tsx` calls local mnemonic generation and import. `crates/sage/src/endpoints/keys.rs` implements those operations, login, logout and deletion. `src-tauri/src/lib.rs` supplies the app data directory. `crates/sage/src/sage.rs` persists selection in `config.toml`, wallet definitions in `wallets.toml`, Sage keychain entries in `keys.bin`, and per-wallet databases in `wallets/<fingerprint>/`.
- The wallet card also clears queued offer uploads and handle refresh timestamps for that fingerprint from webview storage. Direct RPC deletion cannot clear webview storage. The shared network database retains contacts and verified handle mappings. App-wide settings, logs, peers and WalletConnect session storage are separate. Deletion does not revoke external sessions, retract previously published offers, cancel transactions, erase other devices or guarantee forensic erasure.
- No Sage account service or remote account deletion call was found in this path. Sync peers, lookup services, connected apps and marketplaces can receive requests independently. Their logs and retention policies cannot be verified from this repository. Avoid claims that all data stays on-device or that deletion erases third-party records.
