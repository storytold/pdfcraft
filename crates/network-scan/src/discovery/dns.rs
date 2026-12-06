//! DNS wire records used for local service browsing (RFC 1035 and RFC 6763).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub(super) const A: u16 = 1;
pub(super) const PTR: u16 = 12;
pub(super) const TXT: u16 = 16;
pub(super) const AAAA: u16 = 28;
pub(super) const SRV: u16 = 33;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Data {
    Pointer(String),
    Service { host: String, port: u16 },
    Text(BTreeMap<String, String>),
    Address(IpAddr),
}

pub(super) struct Record {
    pub name: String,
    pub data: Data,
    pub ttl: u32,
    pub cache_flush: bool,
}

pub(super) fn question(name: &str, kind: u16) -> Option<Vec<u8>> {
    let mut wire = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    let mut label = Vec::new();
    let mut escaped = false;
    for byte in name.bytes().chain(std::iter::once(b'.')) {
        if !escaped && byte == b'\\' {
            escaped = true;
            continue;
        }
        if !escaped && byte == b'.' {
            if label.is_empty() || label.len() > 63 {
                return None;
            }
            wire.push(label.len() as u8);
            wire.append(&mut label);
        } else {
            label.push(byte);
        }
        escaped = false;
    }
    if !label.is_empty() || wire.len() - 12 >= 255 {
        return None;
    }
    wire.push(0);
    wire.extend_from_slice(&kind.to_be_bytes());
    wire.extend_from_slice(&1u16.to_be_bytes());
    Some(wire)
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// Compression pointers refer to earlier labels. Preserve embedded dots in DNS-SD instance labels.
fn name(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    let mut at = start;
    let mut end = None;
    let mut text = String::new();
    let mut length = 1;
    for _ in 0..128 {
        let n = *bytes.get(at)?;
        if n == 0 {
            return Some((text, end.unwrap_or(at + 1)));
        }
        if n & 0xc0 == 0xc0 {
            let target = usize::from(word(bytes, at)? & 0x3fff);
            if target >= at {
                return None;
            }
            end.get_or_insert(at + 2);
            at = target;
        } else {
            if n > 63 {
                return None;
            }
            let next = at + 1 + usize::from(n);
            let label = std::str::from_utf8(bytes.get(at + 1..next)?).ok()?;
            length += 1 + label.len();
            if length > 255 {
                return None;
            }
            if !text.is_empty() {
                text.push('.');
            }
            for c in label.chars() {
                if c.is_control() {
                    return None;
                }
                if matches!(c, '.' | '\\') {
                    text.push('\\');
                }
                text.push(c);
            }
            at = next;
        }
    }
    None
}

fn properties(mut data: &[u8]) -> Option<BTreeMap<String, String>> {
    if data.is_empty() {
        return None;
    }
    let mut result = BTreeMap::new();
    while let Some((&len, rest)) = data.split_first() {
        let (field, left) = rest.split_at_checked(usize::from(len))?;
        if let Ok(value) = std::str::from_utf8(field)
            && let Some((key, v)) = value.split_once('=')
        {
            result.entry(key.to_ascii_lowercase()).or_insert_with(|| v.to_owned());
        }
        data = left;
    }
    Some(result)
}

pub(super) fn records(bytes: &[u8]) -> Option<Vec<Record>> {
    if bytes.len() < 12 || word(bytes, 2)? & 0xf80f != 0x8000 {
        return None;
    }
    let questions = usize::from(word(bytes, 4)?);
    let count = usize::from(word(bytes, 6)?) + usize::from(word(bytes, 8)?) + usize::from(word(bytes, 10)?);
    if questions + count > 512 {
        return None;
    }
    let mut at = 12;
    for _ in 0..questions {
        at = name(bytes, at)?.1 + 4;
        bytes.get(..at)?;
    }
    let mut out = Vec::new();
    for _ in 0..count {
        let (owner, fields) = name(bytes, at)?;
        let kind = word(bytes, fields)?;
        let class = word(bytes, fields + 2)?;
        let ttl = u32::from_be_bytes(bytes.get(fields + 4..fields + 8)?.try_into().ok()?);
        let start = fields + 10;
        at = start + usize::from(word(bytes, fields + 8)?);
        let raw = bytes.get(start..at)?;
        if class & 0x7fff != 1 {
            continue;
        }
        let data = match kind {
            PTR => {
                let (n, end) = name(bytes, start)?;
                if end != at {
                    continue;
                }
                Data::Pointer(n)
            }
            SRV if raw.len() >= 7 => {
                let (host, end) = name(bytes, start + 6)?;
                if end != at {
                    continue;
                }
                Data::Service { host, port: word(bytes, start + 4)? }
            }
            TXT => match properties(raw) {
                Some(txt) => Data::Text(txt),
                None => continue,
            },
            A if raw.len() == 4 => Data::Address(Ipv4Addr::from(<[u8; 4]>::try_from(raw).ok()?).into()),
            AAAA if raw.len() == 16 => Data::Address(Ipv6Addr::from(<[u8; 16]>::try_from(raw).ok()?).into()),
            _ => continue,
        };
        out.push(Record { name: owner, data, ttl, cache_flush: class & 0x8000 != 0 });
    }
    Some(out)
}
