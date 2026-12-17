/*
 * The coin of an expired partial offer can be spent like any other coin.
 *
 * A partial offer coin is locked in its offer while it can be filled. Once the offer has
 * expired, nobody else can spend it, and the maker claws it back through their own leaf of the
 * coin's puzzle as part of any transaction that spends it. So the coin is selectable and
 * spendable again, and selecting it reclaims the offer's funds.
 *
 * That's only the case once all of these hold:
 *
 * - The offer's terms are known, since they're needed to spend the coin.
 * - The offer has an expiration, at least 600 seconds ago by the wall clock. The chain checks
 *   the expiration against the timestamp of the previous transaction block, which trails real
 *   time, so a fill can still be valid for a while after the local clock passes it. The grace
 *   period keeps a transaction that reclaims the coin from racing such a fill. It must match
 *   PARTIAL_OFFER_RECLAIM_GRACE_SECONDS in sage-database. It's subtracted from unixepoch()
 *   rather than added to the expiration, which can be as large as an i64 allows.
 * - The wallet has the key of the offer's maker, without which it can't spend the coin.
 *
 * Until then, the coin is shown as owned and in an offer, but never as selectable or spendable.
 *
 * expired_partial_offer_hash is the hash of the offer whose coin this is, once those hold, and
 * NULL otherwise. offer_hash still links the coin to its partial offer, unless it's also locked
 * in an open normal offer, which comes first, so that the coin is locked again while that offer
 * is open.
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
      SELECT offers.hash, 0 AS priority FROM offers
      INNER JOIN offer_coins ON offer_coins.offer_id = offers.id
      WHERE offer_coins.coin_id = coins.id
      AND offers.status <= 1
      UNION ALL
      SELECT partial_offers.hash, 1 AS priority FROM partial_offers
      WHERE partial_offers.coin_hash = coins.hash
    )
    ORDER BY priority
    LIMIT 1
  ) AS offer_hash,
  (
    SELECT partial_offers.hash FROM partial_offers
    INNER JOIN p2_partial_offers ON p2_partial_offers.p2_puzzle_id = coins.p2_puzzle_id
    INNER JOIN p2_puzzles AS maker ON maker.hash = p2_partial_offers.maker_puzzle_hash
    INNER JOIN public_keys ON public_keys.p2_puzzle_id = maker.id
    WHERE partial_offers.coin_hash = coins.hash
    AND partial_offers.price_numerator IS NOT NULL
    AND partial_offers.expiration_timestamp IS NOT NULL
    AND unixepoch() - 600 >= partial_offers.expiration_timestamp
    LIMIT 1
  ) AS expired_partial_offer_hash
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
  AND (offer_hash IS NULL OR offer_hash = expired_partial_offer_hash)
  AND (p2_puzzle_kind != 5 OR expired_partial_offer_hash IS NOT NULL)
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
  AND (p2_puzzle_kind != 5 OR expired_partial_offer_hash IS NOT NULL)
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
