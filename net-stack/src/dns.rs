use alloc::string::String;
use alloc::vec::Vec;

use crate::types::{DnsError, Ipv4Addr};
use crate::util::{read_u16, read_u32, write_u16};

const DNS_HEADER_LEN: usize = 12;
const DNS_TYPE_A: u16 = 1;
const DNS_TYPE_CNAME: u16 = 5;
const DNS_CLASS_IN: u16 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EncodedName {
    pub canonical: String,
    pub wire: Vec<u8>,
}

/// Normalize and validate a hostname, returning both its lowercase canonical
/// form (for cache/status) and DNS wire encoding.
pub(crate) fn encode_name(host: &str) -> Result<EncodedName, DnsError> {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() || !trimmed.is_ascii() {
        return Err(DnsError::InvalidName);
    }
    let mut canonical = String::new();
    let mut wire = Vec::with_capacity(trimmed.len() + 2);
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(DnsError::InvalidName);
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(DnsError::InvalidName);
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(DnsError::InvalidName);
        }
        if !canonical.is_empty() {
            canonical.push('.');
        }
        for byte in label.bytes() {
            let lower = byte.to_ascii_lowercase();
            canonical.push(lower as char);
        }
        wire.push(label.len() as u8);
        for byte in label.bytes() {
            wire.push(byte.to_ascii_lowercase());
        }
    }
    wire.push(0);
    if wire.len() > 255 || canonical.len() > 253 {
        return Err(DnsError::InvalidName);
    }
    Ok(EncodedName { canonical, wire })
}

/// Build a recursive A/IN query.
pub(crate) fn build_query(txid: u16, encoded: &EncodedName) -> Vec<u8> {
    let mut packet = Vec::with_capacity(DNS_HEADER_LEN + encoded.wire.len() + 4);
    packet.resize(DNS_HEADER_LEN, 0);
    write_u16(&mut packet, 0, txid);
    write_u16(&mut packet, 2, 0x0100); // standard query, recursion desired
    write_u16(&mut packet, 4, 1); // QDCOUNT
    packet.extend_from_slice(&encoded.wire);
    packet.extend_from_slice(&DNS_TYPE_A.to_be_bytes());
    packet.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    packet
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DnsAnswer {
    pub ip: Ipv4Addr,
    pub ttl_secs: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DnsResponseError {
    Error(DnsError),
    /// Try another server before surfacing this error.
    Retry(DnsError),
}

fn rc(error: DnsError) -> Result<DnsAnswer, DnsResponseError> {
    Err(DnsResponseError::Error(error))
}

fn retry(error: DnsError) -> Result<DnsAnswer, DnsResponseError> {
    Err(DnsResponseError::Retry(error))
}

/// Parse and validate a DNS response against the exact question we asked.
pub(crate) fn parse_response(
    packet: &[u8],
    expected_txid: u16,
    expected_name: &EncodedName,
) -> Result<DnsAnswer, DnsResponseError> {
    if packet.len() < DNS_HEADER_LEN {
        return retry(DnsError::BadResponse);
    }
    if read_u16(packet, 0) != Some(expected_txid) {
        return retry(DnsError::BadResponse);
    }
    let flags = read_u16(packet, 2).unwrap_or(0);
    if flags & 0x8000 == 0 {
        return retry(DnsError::BadResponse);
    }
    if (flags >> 11) & 0xf != 0 {
        return retry(DnsError::BadResponse);
    }
    if flags & 0x0200 != 0 {
        return retry(DnsError::Truncated);
    }
    let rcode = flags & 0xf;
    match rcode {
        0 => {}
        1 => return rc(DnsError::FormError),
        2 => return retry(DnsError::ServerFailure),
        3 => return rc(DnsError::NxDomain),
        5 => return retry(DnsError::Refused),
        _ => return retry(DnsError::BadResponse),
    }
    let qdcount = read_u16(packet, 4).unwrap_or(0);
    let ancount = read_u16(packet, 6).unwrap_or(0);
    let nscount = read_u16(packet, 8).unwrap_or(0);
    let arcount = read_u16(packet, 10).unwrap_or(0);
    if qdcount != 1 || ancount > 64 || nscount > 64 || arcount > 64 {
        return retry(DnsError::BadResponse);
    }
    let mut cursor = DNS_HEADER_LEN;
    let (question_name, next) = match read_name(packet, cursor, 0) {
        Ok(value) => value,
        Err(_) => return retry(DnsError::BadResponse),
    };
    cursor = next;
    if question_name != expected_name.canonical {
        return retry(DnsError::BadResponse);
    }
    if cursor + 4 > packet.len() {
        return retry(DnsError::BadResponse);
    }
    let qtype = read_u16(packet, cursor).unwrap_or(0);
    let qclass = read_u16(packet, cursor + 2).unwrap_or(0);
    cursor += 4;
    if qtype != DNS_TYPE_A || qclass != DNS_CLASS_IN {
        return retry(DnsError::BadResponse);
    }

    let mut a_records: Vec<(String, Ipv4Addr, u32)> = Vec::new();
    let mut cnames: Vec<(String, String)> = Vec::new();
    for _ in 0..ancount {
        let (owner, next) = match read_name(packet, cursor, 0) {
            Ok(value) => value,
            Err(_) => return retry(DnsError::BadResponse),
        };
        cursor = next;
        if cursor + 10 > packet.len() {
            return retry(DnsError::BadResponse);
        }
        let rtype = read_u16(packet, cursor).unwrap_or(0);
        let rclass = read_u16(packet, cursor + 2).unwrap_or(0);
        let ttl = read_u32(packet, cursor + 4).unwrap_or(0);
        let rdlen = read_u16(packet, cursor + 8).unwrap_or(0) as usize;
        cursor += 10;
        let rdata_end = match cursor.checked_add(rdlen) {
            Some(end) if end <= packet.len() => end,
            _ => return retry(DnsError::BadResponse),
        };
        if rclass == DNS_CLASS_IN && rtype == DNS_TYPE_A {
            if rdlen != 4 {
                return retry(DnsError::BadResponse);
            }
            let ip = Ipv4Addr([
                packet[cursor],
                packet[cursor + 1],
                packet[cursor + 2],
                packet[cursor + 3],
            ]);
            a_records.push((owner, ip, ttl));
        } else if rclass == DNS_CLASS_IN && rtype == DNS_TYPE_CNAME {
            let (target, target_next) = match read_name(packet, cursor, 0) {
                Ok(value) => value,
                Err(_) => return retry(DnsError::BadResponse),
            };
            if target_next != rdata_end {
                return retry(DnsError::BadResponse);
            }
            cnames.push((owner, target));
        }
        cursor = rdata_end;
    }

    // Follow CNAME chains (bounded) and return the first A record for the
    // fully qualified target.
    let mut target = expected_name.canonical.clone();
    for _ in 0..8 {
        if let Some((_, ip, ttl)) = a_records.iter().find(|(owner, _, _)| *owner == target) {
            return Ok(DnsAnswer {
                ip: *ip,
                ttl_secs: *ttl,
            });
        }
        match cnames.iter().find(|(owner, _)| *owner == target) {
            Some((_, next)) => target = next.clone(),
            None => break,
        }
    }
    // Some recursive resolvers include a CNAME chain and the terminal A
    // record but reorder answers. If exactly one A belongs to the chain,
    // accepting it avoids a needless failure while still requiring a valid
    // answer for our question (not an unrelated Additional record).
    let chain_has = |name: &str| {
        name == expected_name.canonical || cnames.iter().any(|(_, target)| target == name)
    };
    if let Some((_, ip, ttl)) = a_records.iter().find(|(owner, _, _)| chain_has(owner)) {
        return Ok(DnsAnswer {
            ip: *ip,
            ttl_secs: *ttl,
        });
    }
    rc(DnsError::NoData)
}

/// Read a possibly-compressed DNS name and return `(canonical, next_offset)`.
fn read_name(packet: &[u8], start: usize, depth: usize) -> Result<(String, usize), ()> {
    if depth > 16 || start >= packet.len() {
        return Err(());
    }
    let mut labels: Vec<String> = Vec::new();
    let mut cursor = start;
    let mut next_offset = None;
    let mut wire_len = 1usize; // terminating zero
    let mut jumps = 0usize;
    loop {
        if cursor >= packet.len() {
            return Err(());
        }
        let len = packet[cursor];
        if len == 0 {
            cursor += 1;
            if next_offset.is_none() {
                next_offset = Some(cursor);
            }
            break;
        }
        if len & 0xc0 == 0xc0 {
            if cursor + 1 >= packet.len() {
                return Err(());
            }
            let pointer = (((len & 0x3f) as usize) << 8) | packet[cursor + 1] as usize;
            // Compression pointers must point strictly backwards. This
            // rejects self-pointers and loops without unbounded traversal.
            if pointer >= cursor {
                return Err(());
            }
            if next_offset.is_none() {
                next_offset = Some(cursor + 2);
            }
            cursor = pointer;
            jumps += 1;
            if jumps > 16 {
                return Err(());
            }
            continue;
        }
        if len & 0xc0 != 0 {
            return Err(());
        }
        let label_len = len as usize;
        if label_len > 63 || cursor + 1 + label_len > packet.len() {
            return Err(());
        }
        let label = core::str::from_utf8(&packet[cursor + 1..cursor + 1 + label_len])
            .map_err(|_| ())?
            .to_ascii_lowercase();
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(());
        }
        wire_len += label_len + 1;
        if wire_len > 255 {
            return Err(());
        }
        labels.push(label);
        cursor += 1 + label_len;
    }
    let canonical = labels.join(".");
    Ok((canonical, next_offset.unwrap_or(cursor)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(host: &str) -> EncodedName {
        encode_name(host).unwrap()
    }

    fn response(query: &[u8], rcode: u16, tc: bool) -> Vec<u8> {
        let mut out = query[..12].to_vec();
        write_u16(&mut out, 2, 0x8180 | (if tc { 0x0200 } else { 0 }) | rcode);
        write_u16(&mut out, 6, 1);
        out.extend_from_slice(&query[12..]);
        out
    }

    fn push_a(out: &mut Vec<u8>, owner_pointer: u16, ip: [u8; 4], ttl: u32) {
        out.extend_from_slice(&owner_pointer.to_be_bytes());
        out.extend_from_slice(&DNS_TYPE_A.to_be_bytes());
        out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
        out.extend_from_slice(&ttl.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&ip);
    }

    #[test]
    fn name_validation_and_wire_encoding() {
        let encoded = encode_name("Example.COM.").ok().unwrap();
        assert_eq!(encoded.canonical, "example.com");
        assert_eq!(encoded.wire, b"\x07example\x03com\x00");
        assert_eq!(encode_name(""), Err(DnsError::InvalidName));
        assert_eq!(encode_name("a..b"), Err(DnsError::InvalidName));
        assert_eq!(encode_name("-bad.example"), Err(DnsError::InvalidName));
        assert_eq!(
            encode_name(&"a".repeat(64)),
            Err(DnsError::InvalidName)
        );
    }

    #[test]
    fn query_and_compressed_a_response() {
        let qname = name("example.com");
        let query = build_query(0x1234, &qname);
        let mut packet = response(&query, 0, false);
        push_a(&mut packet, 0xc00c, [93, 184, 216, 34], 120);
        let answer = parse_response(&packet, 0x1234, &qname).unwrap();
        assert_eq!(answer.ip, Ipv4Addr::new(93, 184, 216, 34));
        assert_eq!(answer.ttl_secs, 120);
    }

    #[test]
    fn cname_chain_is_followed() {
        let qname = name("www.example.com");
        let query = build_query(0x2222, &qname);
        let mut packet = response(&query, 0, false);
        write_u16(&mut packet, 6, 2);
        // CNAME www.example.com -> edge.example.net (compressed target).
        packet.extend_from_slice(&0xc00cu16.to_be_bytes());
        packet.extend_from_slice(&DNS_TYPE_CNAME.to_be_bytes());
        packet.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
        packet.extend_from_slice(&60u32.to_be_bytes());
        let target_offset = packet.len() + 2;
        let target = b"\x04edge\x07example\x03net\x00";
        packet.extend_from_slice(&(target.len() as u16).to_be_bytes());
        packet.extend_from_slice(target);
        push_a(
            &mut packet,
            (0xc000 | (target_offset as u16)) as u16,
            [203, 0, 113, 10],
            60,
        );
        let answer = parse_response(&packet, 0x2222, &qname).unwrap();
        assert_eq!(answer.ip, Ipv4Addr::new(203, 0, 113, 10));
    }

    #[test]
    fn dns_error_rcodes_and_truncation() {
        let qname = name("missing.example");
        let query = build_query(0x3333, &qname);
        assert_eq!(
            parse_response(&response(&query, 3, false), 0x3333, &qname),
            Err(DnsResponseError::Error(DnsError::NxDomain))
        );
        assert_eq!(
            parse_response(&response(&query, 2, false), 0x3333, &qname),
            Err(DnsResponseError::Retry(DnsError::ServerFailure))
        );
        assert_eq!(
            parse_response(&response(&query, 5, false), 0x3333, &qname),
            Err(DnsResponseError::Retry(DnsError::Refused))
        );
        assert_eq!(
            parse_response(&response(&query, 0, true), 0x3333, &qname),
            Err(DnsResponseError::Retry(DnsError::Truncated))
        );
    }

    #[test]
    fn wrong_txid_question_and_pointer_loop_rejected() {
        let qname = name("example.com");
        let query = build_query(0x4444, &qname);
        let good = response(&query, 0, false);
        assert_eq!(
            parse_response(&good, 0x4445, &qname),
            Err(DnsResponseError::Retry(DnsError::BadResponse))
        );
        let other = name("other.example");
        assert_eq!(
            parse_response(&good, 0x4444, &other),
            Err(DnsResponseError::Retry(DnsError::BadResponse))
        );
        let mut looped = response(&query, 0, false);
        write_u16(&mut looped, 6, 1);
        // Answer owner points at its own pointer location (0x0030-ish):
        // forward/self pointers must be rejected.
        let offset = looped.len();
        looped.extend_from_slice(&((0xc000 | offset as u16) as u16).to_be_bytes());
        looped.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 0, 0, 4, 1, 2, 3, 4]);
        assert_eq!(
            parse_response(&looped, 0x4444, &qname),
            Err(DnsResponseError::Retry(DnsError::BadResponse))
        );
    }

    #[test]
    fn no_a_record_is_nodata() {
        let qname = name("text.example");
        let query = build_query(0x5555, &qname);
        let mut packet = response(&query, 0, false);
        write_u16(&mut packet, 6, 0);
        assert_eq!(
            parse_response(&packet, 0x5555, &qname),
            Err(DnsResponseError::Error(DnsError::NoData))
        );
    }
}
