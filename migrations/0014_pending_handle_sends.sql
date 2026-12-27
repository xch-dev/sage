/*
 * Recipient checks for transactions built in this wallet and submitted later.
 * The spend key is independent of signatures and coin spend order. There is no
 * foreign key to synced coins or cached handle mappings: resyncing the wallet
 * or refreshing a mapping must not lose the address a draft was built for.
 */
CREATE TABLE pending_handle_sends (
    spend_key BLOB NOT NULL,
    handle TEXT NOT NULL,
    puzzle_hash BLOB NOT NULL,
    -- Only record recipients common to every draft with these exact spends.
    record_sent BOOLEAN NOT NULL,
    PRIMARY KEY (spend_key, handle, puzzle_hash)
);
