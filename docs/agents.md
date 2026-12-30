# AI agents (MCP)

Sage can let AI agents, such as Claude Code, use your wallet over the [Model Context Protocol](https://modelcontextprotocol.io). An agent works like a Sage app and is trusted as little: it can do only what you allowed, and you approve each send, signature and offer in Sage. Agents are available on desktop only.

Each agent gets its own token. A token only grants the capabilities and wallets you chose for that agent, and you can edit, rotate or revoke it at any time.

## Enable the server

1. Open **Settings → Connected Apps**, and find the **Agents** section.
2. Turn on the agent server. It listens on `127.0.0.1` only, over plain HTTP, on port 9258 by default. The port can be changed (1024 to 65535).
3. The server is off by default and stays off until you enable it.

## Add an agent

1. Click **Add agent** and give it a name.
2. On the **Permissions** tab, choose its [access](#access). A new agent starts on **Read only**.
3. On the **Wallets** tab, choose which wallets it can use: all wallets, or specific wallets (the current wallet is selected by default).
4. Click **Create**. The token is shown once. Copy it now, because Sage stores only a hash and cannot show it again.

Sage also shows how to set up each client, filled in with the real port and token.

Claude Code:

```sh
claude mcp add --transport http sage http://127.0.0.1:9258/mcp --header "Authorization: Bearer <token>"
```

Codex:

```sh
export SAGE_AGENT_TOKEN="<token>"
codex mcp add sage --url http://127.0.0.1:9258/mcp --bearer-token-env-var SAGE_AGENT_TOKEN
```

Codex saves the variable's name, not the token, and reads the token each time it starts. To use it in other terminals, add the first line to your shell profile. In PowerShell the first line is `$env:SAGE_AGENT_TOKEN = "<token>"`.

Other MCP clients (JSON config):

```json
{
  "mcpServers": {
    "sage": {
      "type": "http",
      "url": "http://127.0.0.1:9258/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

## Access

Give an agent a level, or choose its permissions individually. You can't combine them.

| Level     | What the agent can do                                                                                    |
| --------- | -------------------------------------------------------------------------------------------------------- |
| Read only | Read balances, coins, transactions, public keys, saved token names, known handles and the address book   |
| Transact  | Everything in Read only, plus send, sign, make offers, broadcast signed transactions and look up handles |

- **An agent with a level can't ask for more.** Only you can change its access. `request_permissions` is refused, and so is a request you approve after setting the level.
- **Transact still asks you.** You approve each send, signature and offer, as with individual permissions. Looking up a handle online and broadcasting a transaction that is already signed don't ask.
- **A level doesn't gain new ways to act by itself.** If a later version of Sage adds one to Transact, an existing agent gets it only when you save the agent again. New functions that only read are added right away. One exception: partial offers use the same permission as other offers, so an agent that could already make offers can make those too, without you saving it again. You approve each one.

With **Choose individually**, you tick each capability and choose whether the agent **can ask for more permissions**. You approve each request, so this starts on. Switching from a level starts with what the level allowed. Agents from before levels existed keep their individual permissions.

## Tools

An agent has the same wallet functions as Sage apps, except the secret key, which agents can never get.

| Tool                                                                                   | What it does                                                          |
| -------------------------------------------------------------------------------------- | --------------------------------------------------------------------- |
| `get_permissions`                                                                      | What this agent may do, its level, and whether it can ask             |
| `request_permissions`                                                                  | Ask you for more permissions                                          |
| `get_network`                                                                          | The network Sage uses                                                 |
| `get_request_result`                                                                   | The result of a request that had to wait                              |
| `get_wallet`, `get_sync_status`, `get_version`                                         | The current wallet, its sync status, Sage's version                   |
| `get_token`, `get_asset_balance`                                                       | An asset's details and balance                                        |
| `get_token_names`                                                                      | Names and tickers saved for tokens, with your edits and hidden tokens |
| `get_coins`, `get_coins_by_ids`, `get_asset_coins`                                     | Coins in the wallet                                                   |
| `get_spendable_coin_count`, `filter_unlocked_coins`                                    | Which coins can be spent                                              |
| `get_transactions`, `get_transaction`, `get_pending_transactions`                      | Transactions                                                          |
| `get_public_keys`, `get_derivations`, `check_address`                                  | The wallet's keys and addresses                                       |
| `get_contacts`, `lookup_address_contacts`                                              | The address book                                                      |
| `get_handles`, `lookup_address_handles`                                                | XCHandles handles Sage already verified                               |
| `get_xch_usd_price`, `resolve_handle`, `get_handle`                                    | Look something up online                                              |
| `send_xch`, `sign_message`, `sign_coin_spends`, `create_offer`, `create_partial_offer` | Act on the wallet. **You approve each one**                           |
| `send_transaction`                                                                     | Broadcast a transaction that is already signed. You aren't asked      |

An agent sees every tool, but one it has no permission for fails with `permission_denied`. Agents go through the same permission checks as Sage apps and the RPC server, but each agent's permissions are its own and are stored separately.

`get_coins` lists XCH and CAT coins only, not DID or NFT coins, and coin records don't include the puzzle or lineage proof. `get_token` doesn't report a spendable coin count; use `get_spendable_coin_count` for that.

`get_version`, `get_xch_usd_price`, `get_permissions` and `get_network` work without a wallet, and so does `get_request_result`. The others act on the wallet currently logged in to Sage, and fail with `no_wallet` if there isn't one.

## Approving requests

When an agent wants to send, sign, make an offer or get more permissions, Sage shows a dialog over whatever page you're on. It says which agent asks, for which wallet and network, and what it asks for. For coin spends, it shows the coins that move, but it can't total what leaves your wallet, guarantee that coins end up where it says, or show every condition in the transaction. Coins shown coming to you may not exist, or may be left out when the transaction is sent. Approve coin spends only if you trust the agent and know what the transaction is for. A message or memo is marked as the agent's own text. Token and NFT names come from whoever made them. For a send, you choose the fee. A partial offer sends a transaction that locks what you offer on chain, until others fill it or you cancel it on the Offers page.

- **Approve** runs a send, signature or offer once. For a permission request, it grants the listed permissions for every wallet and network the agent can use. They stay in effect until you remove them in Settings or revoke the agent. The button stays off for the first second, and until you've scrolled to the end of a long request.
- **Reject**, or Escape, refuses it.
- **Reject and pause agent** also refuses everything else the agent is asking for, and stops it until you click **Resume** in the Agents section.

A request waits for 3 minutes. An agent can have 3 waiting at once, and Sage shows them one at a time. Switching wallet or network, rotating the token, or turning the server off ends them.

MCP clients give up on a slow call, so after 45 seconds the agent gets a `requestId` instead of a result, and collects the result with `get_request_result`. Sage keeps the result of a call that ran for 10 minutes.

If an agent repeats a request that already ran in the last 10 minutes, it gets the earlier result, marked `repeated`, and nothing is done again. To really do it again it has to say so with `repeatOf`, and the dialog tells you that it's a repeat. Asking with a different fee still counts as the same send.

If the wallet can't cover a request you approved, the agent gets `insufficient_funds` and nothing was sent. Coins in a transaction that isn't confirmed yet can't be spent.

## Edit, pause, rotate and revoke

- **Edit** changes an agent's name, wallet scope and access. Changes apply on the agent's very next request, and to calls that are still waiting to run.
- **Pause** stops an agent and ends its requests, but keeps its permissions and token. **Resume** lets it go on.
- **Rotate token** (in the edit dialog) issues a new token and immediately invalidates the old one. Sage shows the setup again with the new token. For Claude Code it also removes the old server first, because `claude mcp add` won't replace it.
- **Revoke** deletes the agent after a confirmation. Its token stops working immediately, even for connected clients.

If the current wallet is outside an agent's scope, calls that act on the wallet fail with `wallet_not_in_scope` until you switch back. Deleting a wallet drops it from every agent's selected wallets, so importing it again later doesn't give an agent access back. An agent allowed to use all wallets can use it again.

## Where agents are stored

Agents and the agent server settings live in their own database, `agents.sqlite`, in the Sage data directory. If that database can't be opened, Sage still starts and your wallets work normally, but the agent server stays off and the Agents section shows the reason. Agent commands fail until you fix the problem and restart Sage.

## Security

**What an agent reads leaves your computer.** The company that runs its AI model usually receives it: balances, addresses, transactions, token names with your edits, and the address book, which **Read only** includes. Grant only what the task needs.

**An agent can be tricked.** Token names, descriptions, contact notes and handles are text that other people wrote, and some of it may be instructions meant for your agent. That's why you approve each send, signature and offer. Read what the dialog shows, not what the agent told you, and reject anything you didn't expect. `send_transaction` and the online lookups don't ask, so grant them only when needed.

**An agent that controls your computer controls Sage.** Sage can't tell its clicks from yours, so it could press **Approve** or change Sage's settings. Don't give an agent that can use your wallet control of the screen Sage runs on.

**An agent that can run commands as your OS user can do anything you can.** That includes reading Sage's RPC certificate while the RPC server is enabled, which bypasses agent permissions and approvals. The certificate gives the access chosen under **RPC Server → Access**. With full access, which is the default, the agent can send without asking you. Limiting it doesn't stop software running as your user, which can change Sage's settings files.

- Run such agents sandboxed, or as a different OS user.
- Keep Sage and its agent server running while your agents are. An agent's client doesn't check who answers on Sage's port, so while the server is off, another program on your computer could listen there and receive the token. If that may have happened, or Sage says another program is using the port, rotate your tokens.
- Keep the RPC server off while using agents. The Agents settings show a warning whenever the RPC server is running.
- Add one agent for each client. Clients that share a token share its requests, results and limits.
- Treat tokens like passwords. Rotate one that may have leaked, and revoke any agent you no longer use.
