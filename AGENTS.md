# Screenshots in pull requests

If a PR changes how the UI looks or behaves, embed actual screenshots of each affected screen or state in the PR description. Caption them and refresh them after further UI changes. For a refactor with no visible effect, say so in the description.

- Capture the running UI in an isolated test environment. Use `pnpm sandbox` when it [supports the affected state](docs/sandbox.md#what-doesnt-work). Use only disposable test wallets and simulated data. Never upload images containing secrets, recovery phrases, or personal information.
- For existing UI, pair **Before** from the PR base with **After** from the PR head. Match the state, data, theme, and window size. For a new screen or state with no equivalent on the base, show **After** alone.

# User-facing text

- Use the Oxford comma in lists of three or more: "coins, outputs, and raw data".
- Use title case for buttons, menu items, titles, and short labels of fields, switches, and values:
  "Copy Address", "Network Fee". Use sentence case for everything else, such as tooltips,
  placeholders, and any title or label that is a full sentence or a question: "Cancel offer?".
- A short description under a title is one phrase with no period. If it needs two sentences,
  punctuate both.
- Prefer the plain, familiar word: "Back", not "See the words again".
- A copy button that stays on screen shows that it worked for a moment (`useCopied`). Only menu
  items, which close, show a toast.

# Concurrent agent builds

On macOS and Linux, run finite, heavy work from the repo root with
`python3 scripts/agent-run.py`. Raw Cargo commands bypass the queue. Use it for
build, check, test, clippy, SQLx, generators and full builds, including in reviews.

```sh
python3 scripts/agent-run.py cargo test -p sage-sandbox test_send_between_wallets
SQLX_OFFLINE=true python3 scripts/agent-run.py cargo clippy --workspace --all-features --all-targets -- -D warnings
python3 scripts/agent-run.py pnpm build
```

Linked worktrees share two command slots. Keep commands within a slot sequential.
Leave the queue intact while waiting. Run formatting, metadata queries and watchers
directly. Never wrap a server or watcher. Start `pnpm sandbox` normally so only its
Cargo build takes a slot. All required checks still apply.

With `CODEX_THREAD_ID`, `CLAUDECODE` or `NIMIS_THREAD_ID` set, the sandbox build,
`pnpm test:unit`, `pnpm generate:bindings` and `pnpm generate:app-docs` enter the
queue automatically. Each command defaults to two Cargo jobs, Rust test threads,
Rayon threads, system app builds and Vitest workers. Explicit worker flags and environment variables
take precedence. For other agents set `SAGE_AGENT_BUILD=1`. Set `SAGE_AGENT_BUILD=0`
to opt out. CI and Windows skip automatic limits. Separate clones have separate
queues. The OS releases slots on exit. Never remove the coordination file.

## Fast feedback between edits

Keep the same worktree, Cargo target directory and feature flags across edits and
review rounds. Leave incremental artifacts in place. Never copy a whole target
directory from another worktree or share a writable one. Cargo can reuse a stale
test binary when the destination sources have older timestamps.

For a Rust unit test, run the test directly. Skip a separate check first when
the test already builds the code you changed. Drop `--lib` for other targets.

```sh
SQLX_OFFLINE=true python3 scripts/agent-run.py cargo test -p sage-wallet --lib sync_manager::peer_state::tests
```

Before the first frontend command and after dependency changes, run
`pnpm install --frozen-lockfile --prefer-offline` once. This uses the local store
when possible and can fetch missing packages. Keep install scripts enabled.
For a one-off test, use the installed Vitest directly to avoid pnpm startup.
`pnpm test:unit` already passes `src` as a filter, so adding a path can still
select the entire suite.

```sh
python3 scripts/agent-run.py node_modules/.bin/vitest run --dir src src/lib/fees.test.ts
```

Keep test isolation enabled. Verify the intended files and test counts, widen
coverage for shared changes and run all applicable final checks.
