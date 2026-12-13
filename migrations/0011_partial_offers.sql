/*
 * CHIP-0052 partial offers.
 *
 * A partial offer locks the offered asset in a coin that anyone can spend to take part of it,
 * as long as they pay the maker the requested asset at a fixed price. Each fill recreates the
 * coin with what remains, until it's used up or the maker claws it back.
 *
 * The offer is identified by the id of its first coin (hash), which stays the same across
 * fills, and coin_hash is the coin that currently holds the funds (NULL once the offer is
 * completed or cancelled). Neither is a foreign key, nor are the assets, so that an offer and
 * its terms survive the coins or assets being deleted by a resync, and are matched up again
 * when the first coin is found on chain.
 *
 * The first coin is found from its creation memos, which only give the maker and the requested
 * asset. The rest of the terms (price_numerator onwards) are NULL until Sage learns them, by
 * making the offer, importing its offer string, or seeing its first fill. Until then nothing
 * proves the coin is a partial offer, and its p2 puzzle isn't inserted, so it isn't counted
 * in any balance.
 *
 * Each fill pays requested mojos to the maker and releases
 * requested * price_numerator / price_denominator mojos of the offered asset.
 */
CREATE TABLE partial_offers (
  id INTEGER NOT NULL PRIMARY KEY,
  hash BLOB NOT NULL UNIQUE,
  coin_hash BLOB,
  offered_asset_hash BLOB NOT NULL,
  offered_hidden_puzzle_hash BLOB,
  requested_asset_hash BLOB NOT NULL,
  requested_hidden_puzzle_hash BLOB,
  maker_puzzle_hash BLOB NOT NULL,
  initial_amount BLOB NOT NULL,
  price_numerator BLOB,
  price_denominator BLOB,
  min_requested_amount BLOB,
  expiration_timestamp INTEGER,
  required_fee BLOB,
  status INTEGER NOT NULL,
  encoded_offer TEXT,
  inserted_timestamp INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE partial_offer_fills (
  id INTEGER NOT NULL PRIMARY KEY,
  partial_offer_id INTEGER NOT NULL,
  coin_hash BLOB NOT NULL UNIQUE,
  requested_amount BLOB NOT NULL,
  offered_amount BLOB NOT NULL,
  height INTEGER NOT NULL,
  FOREIGN KEY (partial_offer_id) REFERENCES partial_offers(id) ON DELETE CASCADE
);

CREATE INDEX idx_partial_offers_coin_hash ON partial_offers(coin_hash);
CREATE INDEX idx_partial_offers_status ON partial_offers(status);
CREATE INDEX idx_partial_offer_fills_partial_offer_id ON partial_offer_fills(partial_offer_id);

/*
 * The p2 puzzle of a partial offer coin is a p2 puzzle with kind = 5. It's a 1-of-2 of the
 * partial offer puzzle and the maker's own puzzle, which is how the maker claws the coin back.
 */
CREATE TABLE p2_partial_offers (
  id INTEGER NOT NULL PRIMARY KEY,
  p2_puzzle_id INTEGER NOT NULL UNIQUE,
  partial_puzzle_hash BLOB NOT NULL,
  maker_puzzle_hash BLOB NOT NULL,
  FOREIGN KEY (p2_puzzle_id) REFERENCES p2_puzzles(id) ON DELETE CASCADE
);

/*
 * A partial offer coin is locked in its offer for as long as it's unspent, whatever the
 * offer's status (an expired offer still holds the funds until they're clawed back). So the
 * coin views show it as owned and in an offer, but never as selectable or spendable.
 */
DROP VIEW wallet_coins;
DROP VIEW selectable_coins;
DROP VIEW owned_coins;
DROP VIEW spent_coins;
DROP VIEW clawback_coins;
DROP VIEW spendable_coins;

CREATE VIEW wallet_coins AS
SELECT
  coins.id AS coin_id,
  coins.hash AS coin_hash,
  coins.asset_id AS asset_id,
  coins.parent_coin_hash,
  coins.puzzle_hash,
  coins.amount,
  coins.p2_puzzle_id,
  coins.spent_height,
  coins.created_height,
  assets.hash AS asset_hash,
  assets.kind AS asset_kind,
  assets.name AS asset_name,
  assets.ticker AS asset_ticker,
  assets.precision AS asset_precision,
  assets.icon_url AS asset_icon_url,
  assets.description AS asset_description,
  assets.is_visible AS asset_is_visible,
  assets.is_sensitive_content AS asset_is_sensitive_content,
  assets.hidden_puzzle_hash AS asset_hidden_puzzle_hash,
  p2_puzzles.hash AS p2_puzzle_hash,
  p2_puzzles.kind AS p2_puzzle_kind,
  clawbacks.sender_puzzle_hash AS clawback_sender_puzzle_hash,
  clawbacks.receiver_puzzle_hash AS clawback_receiver_puzzle_hash,
  clawbacks.expiration_seconds AS clawback_expiration_seconds,
  clawbacks.version AS clawback_version,
  p2_options.expiration_seconds AS option_expiration_seconds,
  sender_p2_puzzle.id AS clawback_sender_p2_puzzle_id,
  receiver_p2_puzzle.id AS clawback_receiver_p2_puzzle_id,
  option_creator_p2_puzzle.id AS option_creator_p2_puzzle_id,
  created_blocks.timestamp AS created_timestamp,
  spent_blocks.timestamp AS spent_timestamp,
  (
    SELECT hash FROM mempool_items
    INNER JOIN mempool_coins ON mempool_coins.mempool_item_id = mempool_items.id
    WHERE mempool_coins.coin_id = coins.id
    AND mempool_coins.is_input = TRUE
    LIMIT 1
  ) AS mempool_item_hash,
  (
    SELECT hash FROM (
      SELECT offers.hash FROM offers
      INNER JOIN offer_coins ON offer_coins.offer_id = offers.id
      WHERE offer_coins.coin_id = coins.id
      AND offers.status <= 1
      UNION ALL
      SELECT partial_offers.hash FROM partial_offers
      WHERE partial_offers.coin_hash = coins.hash
    )
    LIMIT 1
  ) AS offer_hash
FROM coins
  INNER JOIN assets ON assets.id = coins.asset_id
  INNER JOIN p2_puzzles ON p2_puzzles.id = coins.p2_puzzle_id
  LEFT JOIN clawbacks ON clawbacks.p2_puzzle_id = p2_puzzles.id
  LEFT JOIN p2_options ON p2_options.p2_puzzle_id = p2_puzzles.id
  LEFT JOIN p2_puzzles AS sender_p2_puzzle ON sender_p2_puzzle.hash = clawbacks.sender_puzzle_hash
  LEFT JOIN p2_puzzles AS receiver_p2_puzzle ON receiver_p2_puzzle.hash = clawbacks.receiver_puzzle_hash
  LEFT JOIN p2_puzzles AS option_creator_p2_puzzle ON option_creator_p2_puzzle.hash = p2_options.creator_puzzle_hash
  LEFT JOIN blocks AS created_blocks ON created_blocks.height = coins.created_height
  LEFT JOIN blocks AS spent_blocks ON spent_blocks.height = coins.spent_height;

CREATE VIEW selectable_coins AS
SELECT *
FROM wallet_coins
WHERE 1=1
  AND created_height IS NOT NULL
  AND spent_height IS NULL
  AND mempool_item_hash IS NULL
  AND offer_hash IS NULL
  AND p2_puzzle_kind != 5
  AND NOT EXISTS (
    SELECT 1 FROM mempool_coins
    WHERE mempool_coins.coin_id = wallet_coins.coin_id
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

CREATE VIEW owned_coins AS
SELECT *
FROM wallet_coins
WHERE 1=1
  AND spent_height IS NULL
  AND mempool_item_hash IS NULL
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

CREATE VIEW spent_coins AS
SELECT *
FROM wallet_coins
WHERE spent_height IS NOT NULL OR mempool_item_hash IS NOT NULL;

CREATE VIEW clawback_coins AS
SELECT *
FROM wallet_coins
WHERE 1=1
  AND spent_height IS NULL
  AND (
    clawback_sender_p2_puzzle_id IS NOT NULL
    OR clawback_receiver_p2_puzzle_id IS NOT NULL
  );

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
