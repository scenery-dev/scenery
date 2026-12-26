//! What every upload is checked against before it leaves the machine.

/// JSON keys whose string values are free text (error words a failing code
/// path wrote), masked with `path_mask::mask_free_text_with`: the account
/// and computer names are masked there as words, never in tool names,
/// slugs or keys.
pub const FREE_TEXT_KEYS: &[&str] = &[
    "error",
    "error_message",
    "message",
    "detail",
    "reason",
    "text",
    "summary",
];
