/*
 * An option can ask for a revocable CAT, whichever terms the wallet knows for the CAT itself.
 */
ALTER TABLE options ADD COLUMN strike_hidden_puzzle_hash BLOB;

/*
 * What an option holds is only relied on once it has been checked on-chain, so options that are
 * already saved are looked up again. That happens for its coins as well, which are treated as if they
 * haven't been synced yet. One that hasn't been created can't be looked up, but it's synced once
 * it has been.
 */
ALTER TABLE options ADD COLUMN is_verified BOOLEAN NOT NULL DEFAULT FALSE;

DELETE FROM coins
WHERE created_height IS NULL AND asset_id IN (SELECT asset_id FROM options);

UPDATE coins SET asset_id = NULL
WHERE asset_id IN (SELECT asset_id FROM options);
