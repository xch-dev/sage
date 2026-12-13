# Screenshots in pull requests

If a PR changes how the UI looks or behaves, embed actual screenshots of each affected screen or state in the PR description. Caption them and refresh them after further UI changes. For a refactor with no visible effect, say so in the description.

- Capture the running UI in an isolated test environment. Use `pnpm sandbox` when it [supports the affected state](docs/sandbox.md#what-doesnt-work). Use only disposable test wallets and simulated data. Never upload images containing secrets, recovery phrases, or personal information.
- For existing UI, pair **Before** from the PR base with **After** from the PR head. Match the state, data, theme, and window size. For a new screen or state with no equivalent on the base, show **After** alone.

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
