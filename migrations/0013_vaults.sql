/*
 * A vault wallet's database follows a single vault, whose launcher ID is in wallets.toml.
 *
 * vault_coins is the vault singleton's history, starting with its launcher. These aren't in the
 * coins table, since the vault's own coin is never part of a balance or a coin list.
 *
 * inner_puzzle_hash is NULL for the launcher, and for a coin whose inner puzzle isn't known yet.
 * is_melted is set when the coin's spend ended the vault. A coin that was spent without a child
 * here, and that isn't melted, hasn't been followed further yet.
 *
 * is_settled is set once peers agree that the coin is there, and that whatever the vault was before
 * it is final. From then on, nothing can bring back the keys that the vault had before.
 *
 * Coins on both sides of a reorg can be here at once. created_height is NULL for the ones that
 * aren't on chain, which aren't part of the vault's history.
 */
CREATE TABLE vault_coins (
  id INTEGER NOT NULL PRIMARY KEY,
  hash BLOB NOT NULL UNIQUE,
  parent_coin_hash BLOB NOT NULL,
  puzzle_hash BLOB NOT NULL,
  amount BLOB NOT NULL,
  inner_puzzle_hash BLOB,
  created_height INTEGER,
  spent_height INTEGER,
  is_melted BOOLEAN NOT NULL DEFAULT FALSE,
  is_settled BOOLEAN NOT NULL DEFAULT FALSE,
  FOREIGN KEY (created_height) REFERENCES blocks(height) ON DELETE CASCADE,
  FOREIGN KEY (spent_height) REFERENCES blocks(height) ON DELETE SET NULL
);

CREATE INDEX idx_vault_coins_parent_coin_hash ON vault_coins(parent_coin_hash);
CREATE INDEX idx_vault_coins_inner_puzzle_hash ON vault_coins(inner_puzzle_hash);
CREATE INDEX idx_vault_coins_created_height ON vault_coins(created_height);
CREATE INDEX idx_vault_coins_spent_height ON vault_coins(spent_height);

/*
 * What's behind an inner puzzle hash that the vault has had, which has always been checked by
 * rebuilding it. These don't depend on the chain, so a reorg or resync leaves them alone.
 *
 * Versions:
 * Legacy = 0
 * ForceSingletonRecreation = 1
 *
 * Sources:
 * Memo = 0
 * Kit = 1
 * Sage = 2 (this wallet made it)
 *
 * In the recovery state there's no recovery side. Instead, target_inner_puzzle_hash is the config
 * that finishing the recovery leads to.
 */
CREATE TABLE vault_configs (
  id INTEGER NOT NULL PRIMARY KEY,
  inner_puzzle_hash BLOB NOT NULL UNIQUE,
  version INTEGER NOT NULL,
  wait INTEGER NOT NULL,
  custody_threshold INTEGER NOT NULL,
  recovery_threshold INTEGER,
  target_inner_puzzle_hash BLOB,
  target_amount BLOB,
  is_sealed BOOLEAN,
  source INTEGER NOT NULL
);

/*
 * Kinds:
 * Bls = 0
 * Secp256r1 = 1
 * Secp256k1 = 2
 * Passkey = 3
 * Singleton = 4 (key is a launcher ID)
 */
CREATE TABLE vault_config_members (
  id INTEGER NOT NULL PRIMARY KEY,
  vault_config_id INTEGER NOT NULL,
  is_recovery BOOLEAN NOT NULL,
  position INTEGER NOT NULL,
  kind INTEGER NOT NULL,
  key BLOB NOT NULL,
  is_puzzle_signed BOOLEAN NOT NULL,
  FOREIGN KEY (vault_config_id) REFERENCES vault_configs(id) ON DELETE CASCADE,
  UNIQUE (vault_config_id, is_recovery, position)
);

/*
 * The recoveries that have been started, by the inner puzzle hash of the vault while it's being
 * recovered. The hashes of its two sides come from the spend that started it, so that it can be
 * stopped even if it can't be told what it leads to.
 *
 * Origins:
 * Unknown = 0 (the user is warned about it)
 * Sage = 1 (this wallet started it)
 * Acknowledged = 2 (the user says that they started it elsewhere)
 */
CREATE TABLE vault_recoveries (
  id INTEGER NOT NULL PRIMARY KEY,
  inner_puzzle_hash BLOB NOT NULL UNIQUE,
  custody_side_hash BLOB NOT NULL,
  finish_hash BLOB NOT NULL,
  origin INTEGER NOT NULL
);

/*
 * What this wallet has signed to stop a recovery, so that it can be told apart from somebody else
 * stopping it. coin_hash is the coin of the vault that's spent, and inner_puzzle_hash is what the
 * vault has after that. It can't have been this once it has expired.
 */
CREATE TABLE vault_recovery_stops (
  id INTEGER NOT NULL PRIMARY KEY,
  coin_hash BLOB NOT NULL,
  inner_puzzle_hash BLOB NOT NULL,
  expiration_timestamp INTEGER NOT NULL,
  UNIQUE (coin_hash, inner_puzzle_hash)
);

/*
 * The marker of each recovery key, which lets the vault be found with that key alone.
 *
 * The signature is kept from when the key was last available, so that the marker can be put on chain
 * without it. It's NULL if the key never was. coin_hash is the marker once it's on chain, and
 * is_checked is set once that has been looked up.
 */
CREATE TABLE vault_markers (
  id INTEGER NOT NULL PRIMARY KEY,
  public_key BLOB NOT NULL UNIQUE,
  signature BLOB,
  coin_hash BLOB,
  created_height INTEGER,
  is_checked BOOLEAN NOT NULL DEFAULT FALSE
);

/*
 * Transactions that decide who controls the vault, which are saved before they're broadcast. If
 * one were lost, so could the vault that it creates or the key that it puts in charge.
 *
 * Kinds:
 * Create = 0
 * ChangeKeys = 1
 * StartRecovery = 2
 * StopRecovery = 3
 * FinishRecovery = 4
 *
 * inner_puzzle_hash is what the vault has once the operation is done, and spend_bundle is the
 * latest attempt at it. payer is the fingerprint of the wallet that pays for it, if it isn't the
 * vault itself. last_expiration_timestamp is when the last of all attempts expires, since any of them
 * could still be confirmed until then. If is_cancelled is set, it isn't submitted anymore, though it could still be
 * confirmed. If cancel_spend_bundle is set as well, that's submitted instead, so that the operation
 * can never happen.
 *
 * is_ready isn't set while finishing a recovery still has to wait. Once that's over, it's checked
 * whether the recovery should be finished at all, and whether the paying wallet has used its coins for
 * something else in the meantime. It isn't submitted before that.
 *
 * It's deleted once it's final, which is when confirmed_height is deep enough. If something else
 * made it impossible, is_failed is set once that's final. error is why it was last turned down.
 */
CREATE TABLE vault_operations (
  id INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
  kind INTEGER NOT NULL,
  inner_puzzle_hash BLOB NOT NULL,
  spend_bundle BLOB NOT NULL,
  payer INTEGER,
  fee BLOB NOT NULL,
  expiration_timestamp INTEGER,
  last_expiration_timestamp INTEGER,
  is_cancelled BOOLEAN NOT NULL DEFAULT FALSE,
  cancel_spend_bundle BLOB,
  is_ready BOOLEAN NOT NULL DEFAULT TRUE,
  confirmed_height INTEGER,
  is_failed BOOLEAN NOT NULL DEFAULT FALSE,
  error TEXT,
  inserted_timestamp INTEGER NOT NULL DEFAULT (unixepoch())
);

/*
 * Transactions that the vault signed, along with the coins that it approved the spends of. What a
 * vault signs stays valid until it expires, so anyone who has seen it can submit it again, even
 * after a peer turned it down or a reorg took it out of a block.
 *
 * If is_submitted isn't set, it was only given to whoever asked for it, such as a connected app.
 * That's up to them to submit, so this wallet doesn't.
 *
 * So unlike mempool_items, these are kept until a coin that they spend was spent in a block that's
 * final, or until a block that's final is past the expiration. Until then, the coins aren't used
 * for anything else, since the user could end up paying twice.
 */
CREATE TABLE vault_transactions (
  id INTEGER NOT NULL PRIMARY KEY,
  hash BLOB NOT NULL UNIQUE,
  spend_bundle BLOB NOT NULL,
  expiration_timestamp INTEGER NOT NULL,
  is_submitted BOOLEAN NOT NULL
);

CREATE TABLE vault_transaction_coins (
  coin_hash BLOB NOT NULL,
  vault_transaction_id INTEGER NOT NULL,
  PRIMARY KEY (coin_hash, vault_transaction_id),
  FOREIGN KEY (vault_transaction_id) REFERENCES vault_transactions(id) ON DELETE CASCADE
);

CREATE INDEX idx_vault_transaction_coins_transaction
  ON vault_transaction_coins(vault_transaction_id);

/*
 * Coins of this wallet that pay for another wallet's vault. If a reorg brought one back and it was
 * used for something else, the vault would never exist again, along with anything sent to it. So
 * they aren't used until that's final. If what they pay for expires, `expires_at` is when the last
 * thing that was signed with them does.
 */
CREATE TABLE held_coins (
  id INTEGER NOT NULL PRIMARY KEY,
  coin_hash BLOB NOT NULL UNIQUE,
  launcher_id BLOB NOT NULL,
  expires_at INTEGER
);

CREATE INDEX idx_held_coins_launcher_id ON held_coins(launcher_id);

/*
 * The vault's addresses are a p2 puzzle with kind = 6. They're spent by a message from the vault,
 * so they stay the same whatever happens to its keys.
 */
CREATE TABLE p2_singletons (
  id INTEGER NOT NULL PRIMARY KEY,
  p2_puzzle_id INTEGER NOT NULL UNIQUE,
  launcher_id BLOB NOT NULL,
  nonce INTEGER NOT NULL UNIQUE,
  FOREIGN KEY (p2_puzzle_id) REFERENCES p2_puzzles(id) ON DELETE CASCADE
);

/*
 * Coins that a vault has reserved for an offer are a p2 puzzle with kind = 7. They can be spent
 * with a fixed set of conditions, which is how the offer is taken, or by a message from the vault,
 * which is how it takes them back.
 *
 * Versions:
 * Legacy = 0
 * FixedPuzzleMember = 1
 *
 * The conditions are the solution of the fixed side, and come from the coin's memo.
 */
CREATE TABLE p2_conditions_or_singletons (
  id INTEGER NOT NULL PRIMARY KEY,
  p2_puzzle_id INTEGER NOT NULL UNIQUE,
  nonce INTEGER NOT NULL,
  version INTEGER NOT NULL,
  fixed_conditions_hash BLOB NOT NULL,
  fixed_conditions BLOB NOT NULL,
  FOREIGN KEY (p2_puzzle_id) REFERENCES p2_puzzles(id) ON DELETE CASCADE
);

/*
 * Reserved coins belong to an offer, even if this wallet doesn't have it. So they can be spent
 * when they're asked for, but they're never picked for something else.
 */
DROP VIEW selectable_coins;

CREATE VIEW selectable_coins AS
SELECT *
FROM wallet_coins
WHERE 1=1
  AND created_height IS NOT NULL
  AND spent_height IS NULL
  AND mempool_item_hash IS NULL
  AND offer_hash IS NULL
  AND p2_puzzle_kind NOT IN (5, 7)
  AND NOT EXISTS (
    SELECT 1 FROM mempool_coins
    WHERE mempool_coins.coin_id = wallet_coins.coin_id
  )
  AND NOT EXISTS (
    SELECT 1 FROM vault_transaction_coins
    WHERE vault_transaction_coins.coin_hash = wallet_coins.coin_hash
  )
  AND NOT EXISTS (
    SELECT 1 FROM held_coins
    WHERE held_coins.coin_hash = wallet_coins.coin_hash
  )
  AND (
    clawback_expiration_seconds IS NULL
    OR (
      clawback_version = 2
      AND clawback_receiver_p2_puzzle_id IS NOT NULL
      AND unixepoch() >= clawback_expiration_seconds
    )
  )
  AND (
    option_expiration_seconds IS NULL
    OR (option_creator_p2_puzzle_id IS NOT NULL AND unixepoch() >= option_expiration_seconds)
  );

DROP VIEW spendable_coins;

CREATE VIEW spendable_coins AS
SELECT *
FROM wallet_coins
WHERE 1=1
  AND spent_height IS NULL
  AND p2_puzzle_kind != 5
  AND NOT EXISTS (
    SELECT 1 FROM mempool_coins
    WHERE mempool_coins.coin_id = wallet_coins.coin_id
  )
  AND NOT EXISTS (
    SELECT 1 FROM vault_transaction_coins
    WHERE vault_transaction_coins.coin_hash = wallet_coins.coin_hash
  )
  AND (
    clawback_expiration_seconds IS NULL
    OR (
      clawback_version = 2
      AND (
        (clawback_receiver_p2_puzzle_id IS NOT NULL AND unixepoch() >= clawback_expiration_seconds)
        OR (clawback_sender_p2_puzzle_id IS NOT NULL AND unixepoch() < clawback_expiration_seconds)
      )
    )
    OR (
      clawback_version = 1
      AND clawback_sender_p2_puzzle_id IS NOT NULL
    )
  )
  AND (
    option_expiration_seconds IS NULL
    OR (option_creator_p2_puzzle_id IS NOT NULL AND unixepoch() >= option_expiration_seconds)
  );
