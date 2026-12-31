//! Web addresses as PDF stores them.

/// Bytes of `u` as a 7-bit ASCII URI string (ISO 32000-2 §12.6.4.8): other bytes and spaces are
/// percent-encoded, and escapes already in `u` are kept.
pub fn uri_bytes(u: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(u.len());
    for &b in u.as_bytes() {
        if (0x21..=0x7e).contains(&b) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    out
}
