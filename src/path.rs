//! Path segment encoding: each value becomes exactly one path segment.

use crate::error::Error;

/// Percent-encodes `value` as a single path segment. Everything but unreserved characters
/// (`A-Z a-z 0-9 - . _ ~`) is encoded, so `/`, `?`, `#` and `%` can't change the path.
/// Empty values and the dot segments `.` / `..` are refused.
pub(crate) fn segment(name: &str, value: &str) -> Result<String, Error> {
    if value.is_empty() {
        return Err(Error::InvalidArgument(format!("`{name}` must not be empty")));
    }
    if value == "." || value == ".." {
        return Err(Error::InvalidArgument(format!("`{name}` must not be `.` or `..`")));
    }
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::segment;

    #[test]
    fn encodes() {
        assert_eq!(segment("id", "a/b").unwrap(), "a%2Fb");
        assert_eq!(segment("id", "a?b#c%d").unwrap(), "a%3Fb%23c%25d");
        assert_eq!(segment("id", "../x").unwrap(), "..%2Fx");
        assert_eq!(segment("email", "ada+1@example.com").unwrap(), "ada%2B1%40example.com");
        assert_eq!(segment("id", "é").unwrap(), "%C3%A9");
        assert!(segment("id", "").is_err());
        assert!(segment("id", "..").is_err());
        assert!(segment("id", ".").is_err());
    }
}
