/// Whether a character changes how text around it is displayed without being
/// visible itself: bidirectional overrides, embeddings and isolates.
pub(crate) fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Whether a character is invisible, or reorders the text around it, and has no
/// use in a contact's name or another short text from elsewhere. Joiners and variation selectors are needed by emoji and some
/// scripts, so they're allowed, and are instead ignored when names are compared
/// (see `contact_name_key` in the contacts endpoints).
pub(crate) fn is_hidden(c: char) -> bool {
    is_bidi_control(c)
        || matches!(
            c,
            // Directional marks can reorder what's displayed, so a name containing them
            // can look like a different name.
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180E}'
                | '\u{200B}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{2060}'..='\u{2065}'
                | '\u{206A}'..='\u{206F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{FDD0}'..='\u{FDEF}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0080}'..='\u{E00FF}'
                | '\u{E01F0}'..='\u{E0FFF}'
        )
        || (c as u32) & 0xFFFE == 0xFFFE
}
