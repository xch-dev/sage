-- Keep the offer queue's pending and active lookups in creation order. The
-- other columns let the offers page find its rows without reading encoded offers.
CREATE INDEX idx_offers_status
    ON offers(status, inserted_timestamp DESC, id, expiration_timestamp, hash);
