//! Names a Windows folder cannot hold.
//!
//! A skill made on a Mac or Linux box can hold `aux.md`, `CON`, `notes.` or
//! `a:b`. Windows either refuses such a name or quietly turns it into
//! something else (a device, a trimmed name, an alternate data stream), so
//! what runs would not be what was reviewed. [`check_component`] says whether
//! one path component is such a name. It is pure and compiled everywhere;
//! only Windows refuses these names (see `name_collision::Collisions::add`
//! and `safe_path::validate_component`).
//!
//! Decided the way Windows itself treats names:
//! - A reserved device name is reserved alone, before any extension, and with
//!   spaces or dots between it and the extension (`CON .txt`, `nul..md`), in
//!   any ASCII case. `CONIN$` and `CONOUT$` count as reserved too.
//! - A name of only dots or spaces is [`WinNameError::TrailingDotOrSpace`].
//! - DEL (0x7F) is allowed; only 0-31 are control characters.
//! - The empty name, `.` and `..` are other code's business: they pass here.

/// Why a name cannot be held by a Windows folder.
#[derive(Debug, PartialEq, Eq)]
pub enum WinNameError {
    /// A device name such as `CON`, `aux.md` or `COM1`.
    Reserved,
    /// One of `< > : " / \ | ? *`.
    BadChar(char),
    /// Ends in `.` or a space, which Windows trims away.
    TrailingDotOrSpace,
    /// A character from 0 to 31.
    Control,
}

impl std::fmt::Display for WinNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reserved => f.write_str("a name Windows keeps for a device"),
            Self::BadChar(c) => write!(f, "the character '{c}', which Windows does not allow"),
            Self::TrailingDotOrSpace => f.write_str("a trailing dot or space, which Windows drops"),
            Self::Control => f.write_str("a control character"),
        }
    }
}

const RESERVED: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// Pure, compiled everywhere. Reserved: CON PRN AUX NUL COM1-9 LPT1-9 COM¹ COM² COM³ LPT¹ LPT² LPT³,
/// alone or before any extension, any case. Bad: < > : " / \ | ? *. Control: 0-31. Trailing `.` or space.
pub fn check_component(name: &str) -> Result<(), WinNameError> {
    if name.is_empty() || name == "." || name == ".." {
        return Ok(());
    }
    for c in name.chars() {
        if (c as u32) < 32 {
            return Err(WinNameError::Control);
        }
        if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            return Err(WinNameError::BadChar(c));
        }
    }
    if is_reserved(name) {
        return Err(WinNameError::Reserved);
    }
    if name.ends_with(['.', ' ']) {
        return Err(WinNameError::TrailingDotOrSpace);
    }
    Ok(())
}

/// The part before the first dot, with trailing spaces dropped, is a device
/// name.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    if RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r)) {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    if !(prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT")) {
        return false;
    }
    let rest: Vec<char> = chars.collect();
    matches!(rest.as_slice(), [d] if matches!(d, '1'..='9' | '¹' | '²' | '³'))
}

#[cfg(test)]
#[path = "win_names_tests.rs"]
mod tests;
