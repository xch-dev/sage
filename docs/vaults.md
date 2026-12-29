# Vaults

A vault is a wallet with two kinds of keys. The **custody key** spends from it. The **recovery key**
can't spend anything. All it can do is replace the custody key, which takes effect after a wait
(12 hours by default) during which the custody key can stop it.

This describes how Sage builds, finds, and spends vaults, for people who work on Sage or on something
that has to understand its vaults. The code is in `crates/sage-wallet/src/vault/`, and the endpoints
are in `crates/sage/src/endpoints/vault*.rs`.

## On chain

A vault is a singleton. Its launcher ID, encoded with the prefix `vault`, is the vault ID.

```
vault singleton
└─ 1 of 2
   ├─ custody: one key, or M of N
   └─ recovery: one key, or M of N
      can only move the vault to the recovery state
recovery state
└─ 1 of 2
   ├─ custody: the same as before, so it can stop the recovery
   └─ finish: after the wait, becomes the vault that was planned at the start, and nothing else
```

- The puzzles are the SDK's MIPS members and restrictions, and each vault coin that Sage makes
  describes its keys in a CHIP-0043 memo. Memos are never trusted. The puzzles are rebuilt from them,
  and have to have the hash that's on chain.
- Sage writes only the newest version of the layout (`VaultVersion::ForceSingletonRecreation`), and
  reads all of them.
- Custody BLS keys sign with `AGG_SIG_PUZZLE`, so a node can move a spend to the vault's newest coin
  (fast forward). That lets several transactions and offers be open at once. Sage also reads and
  spends vaults whose keys sign with `AGG_SIG_ME`, but those can only do one thing at a time. secp256r1
  keys and passkeys are recognized, but Sage can't sign with them.
- A custody key can come from an existing wallet's seed phrase. It's derived from the master key with
  the hardened path `m/12381'/8444'/12'/index'`, so the vault never uses the wallet's own key.
- If the keychain has a custody key of a vault, or a wallet that it's derived from (the first few
  indexes), Sage links it to the vault by itself, also when it's added later. `add_vault_key` is for
  keys that aren't in the keychain yet.
- The finish step needs no signature. Everything about it is fixed when the recovery starts, so
  whoever finishes it can only do what was planned.
- Everything a vault owns is at a P2 singleton address, which depends only on the vault ID and a
  number. It stays the same when the keys change.

The recovery path can't spend the vault's coins, so another wallet in Sage pays the fee for starting
and finishing a recovery. If there's none that can, the recovery is submitted without a fee. The same
happens if the wallet that was paying has been deleted when a step has to be signed again, because the
user didn't agree to pay with another one.

## The recovery marker

Recovery words are enough to find a vault, without its ID or a backup file. That's because each BLS
recovery key has a marker on chain, a coin worth 0 mojos that nobody can spend:

```
puzzle hash: sha256("Sage vault recovery key v1" + public key)
memo:        launcher ID + recovery key's signature over
             "Sage vault marker v1" + network genesis challenge + launcher ID
```

The memo is 128 bytes, and is the coin's only memo. Anybody can make a coin there, so a marker only
counts if the signature is valid. Even then, it only says which vault to look at.

This format can't change. Words that are written down today have to find their vault years from now.

A marker is made along with the vault, or when a new recovery key is set. An imported vault's key may
have none, in which case Sage adds one to the vault's next transaction once it has the key.

## What Sage signs

A signature that names no coin stays valid for as long as the vault has the same keys. So every vault
spend goes through one check (`vault/safety.rs`) before it's signed, wherever it came from. It
refuses a spend unless:

- It can only be used once. It either names the vault's coin, or sends a message to a coin that's
  spent in the same transaction.
- Every message goes to a coin whose spend is part of the transaction and is exactly what the message
  allows. Otherwise somebody could add the missing spend later.
- The vault's keys stay the same, unless it's from one of the commands that change them.
- It expires, other than when a vault is created, or for an offer that's meant to last.
- It makes no coins other than the vault itself, a recovery marker, or the launcher for a mint.
- If somebody else can spend one of the coins too, such as one that can still be taken back, nothing
  but that coin depends on it. When Sage uses such a coin, all of it goes to the vault's own address
  first, in the same transaction.

Sage also refuses to go back to keys that the vault had before, since that could bring back old
offers. A failed payment is only retried with a coin from every earlier attempt, so that no more than
one of them can be confirmed.

## Offers

| Kind     | How it's made                                                                 | What ends it                                      |
| -------- | ----------------------------------------------------------------------------- | ------------------------------------------------- |
| Normal   | Signed by the vault, without a transaction unless coins are split for it      | Cancelling it or changing the keys                |
| Reserved | First moves the exact amounts into coins that are only for this offer         | Cancelling it, which takes the coins back         |
| Partial  | Locks the amount in a [CHIP-0052](https://github.com/Chia-Network/chips) coin | Cancelling it, which takes back what's left of it |

- Offers from a vault expire after 7 days by default. Somebody who takes a normal offer can hold up a
  recovery for a block, so one that never expires comes with a warning. `make_partial_offer` has no
  default, since taking a partial offer doesn't involve the vault.
- Reserved and partial offers don't depend on the vault's keys, so they can still be taken after the
  keys change. Changing them offers to cancel these first.
- A vault that hasn't been used since its keys were set, or whose keys sign with `AGG_SIG_ME`,
  reserves coins by default.
- What it takes to get the coins of a reserved offer back is in their memos. For a partial offer,
  it's in a `REMARK` condition of the spend that locks them. So the recovery words are also enough to
  get back what's locked in offers.

When somebody else views a normal offer after the vault was used, a wallet that doesn't know about
fast forward may say that it's no longer valid, even though it can still be taken.

## RPC and connected apps

Vaults have the same endpoints as other wallets for sending, minting, offers, and so on. Each endpoint
says in its documentation what it does for a vault. The ones that are only for vaults are:

| Endpoint                                                                     | What it does                                               |
| ---------------------------------------------------------------------------- | ---------------------------------------------------------- |
| `find_vaults`, `import_vault`                                                | Finds vaults by words, ID, address, or recovery kit        |
| `get_vault`, `get_vault_recovery_kit`                                        | What the open vault is doing, and a file that describes it |
| `get_vault_payers`, `create_vault`                                           | Creates a vault with another wallet's funds                |
| `add_vault_key`                                                              | Lets Sage sign with one of the open vault's keys           |
| `change_vault_keys`                                                          | Changes the keys right away, with the custody key          |
| `start_vault_recovery`, `continue_vault_recovery`                            | Starts to replace the custody key, with the recovery key   |
| `stop_vault_recovery`, `finish_vault_recovery`, `acknowledge_vault_recovery` | Ends a recovery, or says that it's the user's              |
| `raise_vault_operation_fee`, `cancel_vault_operation`                        | For what's still being done to the vault itself            |
| `get_reserved_coins`, `take_back_reserved_coins`                             | The coins that were set aside for offers                   |

Over WalletConnect and in Sage Apps:

- `chip0002_getPublicKeys` returns nothing. `chip0002_signMessage` and `chia_signMessageByAddress`
  are refused, since a vault's address has no public key.
- `chip0002_signCoinSpends` works if the app builds the vault's spend itself, and it passes the check
  above. If it doesn't, it's refused before the user is asked. The same goes for one that sends
  something which somebody other than the vault can take back, or that brings in a revocable token
  which the vault doesn't have any of yet.
- Offers without an expiration get the default of 7 days, which the user sees before approving it.

## Limits

- When you create a vault, change keys or recover it, the screens let you choose up to ten
  custody keys and how many must sign. They create one recovery key. The endpoints can accept
  several recovery keys.
- The vault endpoints require Full RPC access. Read only and Prepare only both exclude them.
- If you lose the recovery key and too many custody keys to sign, nobody can help.
- Sage follows a recovery that somebody else started only while it's running, and only shows it in
  that vault.

## Trying it out

The [sandbox](sandbox.md#vaults) can create a vault, and skip the wait of a recovery.
