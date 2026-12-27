use sage_api::OfferRecordStatus;
use sage_database::OfferStatus;

/// Whether an offer string is a CHIP-0052 partial offer rather than a normal offer.
pub fn is_partial_offer(offer: &str) -> bool {
    offer.trim_start().starts_with("partial1")
}

pub fn encode_offer_status(status: OfferStatus) -> OfferRecordStatus {
    match status {
        OfferStatus::Pending => OfferRecordStatus::Pending,
        OfferStatus::Active => OfferRecordStatus::Active,
        OfferStatus::Completed => OfferRecordStatus::Completed,
        OfferStatus::Cancelled => OfferRecordStatus::Cancelled,
        OfferStatus::Expired => OfferRecordStatus::Expired,
    }
}

pub fn decode_offer_status(status: OfferRecordStatus) -> OfferStatus {
    match status {
        OfferRecordStatus::Pending => OfferStatus::Pending,
        OfferRecordStatus::Active => OfferStatus::Active,
        OfferRecordStatus::Completed => OfferStatus::Completed,
        OfferRecordStatus::Cancelled => OfferStatus::Cancelled,
        OfferRecordStatus::Expired => OfferStatus::Expired,
    }
}
