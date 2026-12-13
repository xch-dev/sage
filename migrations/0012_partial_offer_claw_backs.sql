/*
 * The coin whose spend clawed a partial offer back, and the height of that spend. If a reorg
 * undoes the spend, the offer holds its funds again, and this is how it's matched to the coin.
 */
ALTER TABLE partial_offers ADD COLUMN claw_back_coin_hash BLOB;
ALTER TABLE partial_offers ADD COLUMN claw_back_height INTEGER;

CREATE INDEX idx_partial_offers_claw_back_coin_hash ON partial_offers(claw_back_coin_hash);
