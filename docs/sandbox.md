# Sandbox

`pnpm sandbox` runs Sage's UI in a normal browser against a real Sage backend on a simulated chain.
It needs Rust and `pnpm install`, nothing else. Nothing reaches a real network, and each worktree
gets its own ports and data, so several agents or people can run one at the same time.

Use it to check a UI change by hand or with an agent's browser tools: send, receive, make and take
offers, mint, and so on. For automated coverage of backend behavior, use the tests in
`crates/sage-rpc/src/tests/`.

## Starting and stopping

```bash
pnpm sandbox
```

The first run builds the `sage-sandbox` binary and the workspace packages the UI imports (through
`pnpm dev:prepare`, which caches them), which takes a while. After that a start takes a few seconds. When everything is ready it prints:

```
  alice  http://alice.localhost:<port>  (bridge http://127.0.0.1:<port>/alice)
  bob    http://bob.localhost:<port>  (bridge http://127.0.0.1:<port>/bob)
```

Ctrl+C stops everything and throws the data away. If a run was killed without a chance to clean up,
the next `pnpm sandbox` stops the leftover processes first. That cleanup is skipped on Windows. Only
one sandbox runs per worktree: while one is running, `pnpm sandbox` says so and exits, so use the
running one's `instance.json` instead.

The run writes `.sandbox/` in the worktree root. It is gitignored:

| File            | Contents                                                                        |
| --------------- | ------------------------------------------------------------------------------- |
| `instance.json` | Each wallet's UI URL, bridge URL, fingerprint, mnemonic, and address; log paths |
| `logs/*.log`    | The backend's and Vite's output                                                 |
| `ports.json`    | The ports from the last run, reused when they are still free                    |
| `run.json`      | Process IDs, so the next start can clean up after a crashed run                 |
| `data/`         | Each wallet's Sage data directory, wiped on every start                         |

Agents should read URLs from `instance.json` rather than parsing terminal output. It only exists
while the sandbox is running.

## Iterating on the bridge

If you plan to switch between the browser and Rust sandbox tests in the same worktree,
start with `pnpm sandbox --test-features`. After a change, run a focused test such as
`cargo test -p sage-sandbox test_send_between_wallets`. Restart the sandbox with the same
flag to pick up backend edits. Frontend edits use hot reload.

The flag enables Tokio's `test-util` feature, which the sandbox tests need for a paused
clock. The running sandbox still uses real time. Matching the features lets Cargo reuse
compiled dependencies across the two commands. Changing feature sets can trigger a
one-time rebuild, so stick to plain `pnpm sandbox` for UI-only work. The flag runs no
tests and never reuses wallet data.

## What runs

- A `PeerSimulator` from `chia-wallet-sdk`, on testnet11's genesis. It confirms each transaction as
  soon as it's submitted, so there are no blocks to farm and nothing waits in a mempool.
- Two Sage backends, `alice` and `bob`, each logged in to its own wallet and connected only to the
  simulator. Each wallet starts with 100 TXCH in ten 10 TXCH coins. Their mnemonics are fixed, so
  fingerprints and addresses are the same on every run.
- A bridge (`crates/sage-sandbox`) that serves both backends over plain HTTP in place of Tauri's IPC,
  and stands in for the XCHandles API, Coinset's fee estimates and a Splash node.
- Vite, with `src/sandbox/install.ts` injected ahead of the app. It sends every Tauri command to the
  bridge, forwards sync events to the app, and gives the plugins the UI uses browser stand-ins. Vite
  only injects it in sandbox mode, so it never ships in a build.

## Content Security Policy

Vite serves the UI with the main window's CSP from `src-tauri/tauri.conf.json`, so anything the
CSP would block in a release build is blocked here too, and shows up as a CSP error in the browser
console. Two additions let Vite's dev server work: inline scripts (React Refresh) and `ws:` (HMR).
`tauri dev` doesn't apply the CSP at all, so the sandbox is where to catch a change that needs a new
source, such as an image host over a new scheme or a new kind of connection.

## Two wallets

The host name picks the wallet: `alice.localhost` is alice and `bob.localhost` is bob. Browsers
resolve every `*.localhost` name to 127.0.0.1, and the separate host names keep each wallet's local
storage apart.

Bob plays everyone else. To test receiving, an offer being taken, and so on, act as bob, either in
a second tab or by calling bob's bridge directly.

## Calling the bridge

Every command the UI can call is also an HTTP endpoint on the bridge:

```
POST <bridge>/<wallet>/invoke/<command>
```

The body is the arguments object that the UI passes to Tauri's `invoke`. For most commands this is
`{ "req": { ... } }`, with the same request as the matching function in `src/bindings.ts` and the
same snake_case command name as in `TAURI_INVOKE`. Errors come back as `400` with
`{ "kind", "reason" }`. Amounts are in mojos.

```bash
bridge=$(jq -r .bridge .sandbox/instance.json)
alice=$(jq -r .wallets.alice.address .sandbox/instance.json)

# Bob sends alice 5 TXCH. Alice's open UI updates within a second.
curl -s -X POST "$bridge/bob/invoke/send_xch" -H 'content-type: application/json' \
  -d "{\"req\": {\"address\": \"$alice\", \"amount\": \"5000000000000\", \"fee\": \"0\", \"auto_submit\": true}}"

# Bob issues a CAT.
curl -s -X POST "$bridge/bob/invoke/issue_cat" -H 'content-type: application/json' \
  -d '{"req": {"name": "Test", "ticker": "TST", "amount": "1000000", "fee": "0", "auto_submit": true}}'
```

`GET <bridge>/` lists the wallets, and `GET <bridge>/<wallet>/events` streams that wallet's
`sync-event` payloads as server-sent events.

## Fee estimates

The simulator has no mempool, so the automatic fee's speeds are priced with made-up estimates that
the bridge serves in place of Coinset's. They start as a busy mempool: Fast 20, Standard 10 and
Economy 2 mojos per cost, which Sage raises to the minimum of 5. Both wallets share them.

```bash
# Read them.
curl -s "$bridge/fee-estimates"

# Change them, in mojos per cost, to a hundredth.
curl -s -X POST "$bridge/fee-estimates" -H 'content-type: application/json' \
  -d '{"fast": 48.15, "standard": 12.5, "economy": 6}'

# Turn them off, to see the fallback when there are no estimates: every speed pays 5.
curl -s -X POST "$bridge/fee-estimates" -H 'content-type: application/json' -d 'null'
```

The UI keeps fee rates for up to a minute, so reload the page to see a change at once.

## Passing time

The chain starts three days behind the computer's clock, and `POST /time` skips ahead by up to that
much in total. That's how to get past the wait of a vault's recovery, which takes 12 hours by
default. It can also make blocks, which is how to get to the point where something is final.

```bash
# Skip 12 hours. One block is made afterwards, so that the wallets know about it.
curl -s -X POST "$bridge/time" -H 'content-type: application/json' -d '{"seconds": 43200}'

# Make enough blocks for what was done to a vault to be final.
curl -s -X POST "$bridge/time" -H 'content-type: application/json' -d '{"blocks": 33}'
```

Sage's backend and UI still go by the computer's clock wherever they would outside of the sandbox.
So the time that's left until a recovery can be finished is shown as almost over from the start,
even though it only is once time was skipped.

## Vaults

Alice can create a [vault](vaults.md) with her own funds, in the UI or through the bridge. It's open
once it's made. This also gives it 5 TXCH:

```bash
invoke() { curl -s -X POST "$bridge/$1/invoke/$2" -H 'content-type: application/json' -d "{\"req\": $3}"; }

words=$(invoke alice generate_mnemonic '{"use_24_words": true}' | jq -r .mnemonic)
invoke alice create_vault "{\"name\": \"Savings\", \"recovery_keys\": [\"$words\"], \"fee\": \"0\", \"auto_submit\": true}"

# Whatever is done to a vault has to be in a block before the next thing can be done.
sleep 3 && curl -s -X POST "$bridge/time" -H 'content-type: application/json' -d '{"blocks": 40}'

sleep 3 && vault=$(invoke alice get_sync_status '{}' | jq -r .receive_address)
invoke bob send_xch "{\"address\": \"$vault\", \"amount\": \"5000000000000\", \"fee\": \"0\", \"auto_submit\": true}"
```

To see a recovery that somebody else started, import the vault into bob's wallet with the same words
(`import_vault`), and start it there. To finish one, [pass the time](#passing-time) that it takes.

## Inspecting the page

`window.__SAGE_SANDBOX__` has:

| Field            | Contents                                                                    |
| ---------------- | --------------------------------------------------------------------------- |
| `wallet`         | The wallet this tab talks to                                                |
| `clipboard`      | The last text the app copied, since a browser clipboard may not be readable |
| `openedUrls`     | URLs the app asked to open externally                                       |
| `unsupported`    | Commands that failed because the sandbox has no stand-in for them           |
| `askAsAgent`     | Shows a sample request from an AI agent. See below                          |
| `agentDecisions` | What the user decided about those requests                                  |

`askAsAgent(kind, overrides)` shows the dialog that an agent's request opens. The kind is `sendXch`,
`signMessage`, `signCoinSpends`, `createOffer` or `permissionGrants`. The overrides replace parts of the request, such as
`{ agentNameShared: true }`. Nothing is sent or signed when it's approved.

```js
await __SAGE_SANDBOX__.askAsAgent('sendXch');
```

## What doesn't work

- Mini-apps. They run in native webviews, so the Apps page lists nothing and can't start an app.
  The app logs "Failed to refresh sandbox state" to the console on each load because of this.
- Native features: file dialogs, biometrics, NFC, QR scanning, the share sheet, and window controls.
- The RPC server's "Run on Startup" setting. Start and Stop do run the real server, on the port set
  in the settings (9257 by default, the same as the desktop app), with the sandbox wallet's own
  certificate, so `sage-cli` and Sage's apps can't use it. Pick a port that's in use to check how
  the settings show a server that fails to start.
- The agent (MCP) server settings, since starting it would bind a real port. Settings shows it
  stopped with no agents, and changing anything there fails. Agents' requests can be shown with
  `askAsAgent`.
- CAT names from the token registry, NFT metadata and images from their URIs, and block timestamps.
  The backends run in Sage's test mode, which turns these background lookups off.
- Mempool states. The simulator confirms transactions immediately, so a pending transaction never
  shows as pending.
- Fiat prices still come from the real price APIs.
- Refusals from a Splash node. The stand-in accepts every offer and does nothing with it. Resetting
  the node's URL in Settings goes back to `http://localhost:4000`, where a real node could be
  running, so don't submit offers after that.

## Changing the sandbox

- Nothing in `crates/sage-sandbox` hot-reloads. Restart `pnpm sandbox` to pick up a change there.
  Frontend changes, including to `src/sandbox/install.ts`, hot-reload as usual.
- Tauri commands that are `sage-api` endpoints reach the bridge automatically. A command written by
  hand in `src-tauri/src/commands.rs` needs a case in `crates/sage-sandbox/src/bridge.rs`, and a new
  Tauri plugin call needs a stand-in in `src/sandbox/install.ts`.

## Troubleshooting

- The backend and Vite log to `.sandbox/logs/`. The terminal only shows startup progress and
  failures.
- If a port from `ports.json` is taken, the sandbox picks a free one. The URLs change, so read
  `instance.json` again after a restart.
- If a page shows "`<command>` isn't available in the sandbox", the UI called something without a
  stand-in. See [Changing the sandbox](#changing-the-sandbox).
