# Screenshots in pull requests

If a PR changes how the UI looks or behaves, embed actual screenshots of each affected screen or state in the PR description. Caption them and refresh them after further UI changes. For a refactor with no visible effect, say so in the description.

- Capture the running UI in an isolated test environment. Use `pnpm sandbox` when it [supports the affected state](docs/sandbox.md#what-doesnt-work). Use only disposable test wallets and simulated data. Never upload images containing secrets, recovery phrases, or personal information.
- For existing UI, pair **Before** from the PR base with **After** from the PR head. Match the state, data, theme, and window size. For a new screen or state with no equivalent on the base, show **After** alone.
