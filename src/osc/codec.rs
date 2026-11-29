//! Minimal OSC 1.0 codec.
//!
//! Only the subset VRChat actually puts on the wire is supported: messages
//! carrying `i`, `f`, `s`, `T`, `F` and `N` arguments, plus bundles (so a
//! message wrapped in one still decodes).
//!
//! Everything here is bounds-checked. Malformed input returns an error; it
//! never panics, never allocates from a declared length before checking it
//! against the bytes actually present, and never recurses without a limit.

use thiserror::Error;

const BUNDLE_TAG: &[u8] = b"#bundle\0";
const MAX_BUNDLE_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OscError {
    #[error("packet truncated while reading {0}")]
    Truncated(&'static str),
    #[error("OSC address must start with '/'")]
    BadAddress,
    #[error("OSC type tag string must start with ','")]
    BadTypeTag,
    #[error("unsupported OSC argument type '{0}'")]
    UnsupportedType(char),
    #[error("invalid UTF-8 in {0}")]
    BadUtf8(&'static str),
    #[error("bundle element declares {0} bytes but only {1} remain")]
    BadBundle(usize, usize),
    #[error("bundle element has non-positive size {0}")]
    BadBundleSize(i32),
    #[error("bundle nesting deeper than {MAX_BUNDLE_DEPTH}")]
    BundleTooDeep,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Int(i32),
    Float(f32),
    Str(String),
    Bool(bool),
    Nil,
}

impl Arg {
    /// Best-effort read as a bool. VRChat sends Bool parameters as `T`/`F`,
    /// but ints and floats are accepted too because the OSC config file lets a
    /// user retype a parameter, and other senders are not always literal.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Arg::Bool(b) => Some(*b),
            Arg::Int(i) => Some(*i != 0),
            Arg::Float(f) => Some(*f != 0.0),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Arg::Float(f) => Some(*f),
            Arg::Int(i) => Some(*i as f32),
            Arg::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Arg::Int(i) => Some(*i),
            Arg::Float(f) => Some(*f as i32),
            Arg::Bool(b) => Some(i32::from(*b)),
            _ => None,
        }
    }
}

impl std::fmt::Display for Arg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Arg::Int(value) => write!(f, "{value}"),
            Arg::Float(value) => write!(f, "{value}"),
            Arg::Str(value) => write!(f, "{value:?}"),
            Arg::Bool(value) => write!(f, "{value}"),
            Arg::Nil => write!(f, "nil"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub address: String,
    pub args: Vec<Arg>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    pub timetag: u64,
    pub packets: Vec<Packet>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Packet {
    Message(Message),
    Bundle(Bundle),
}

impl Packet {
    pub fn message(address: impl Into<String>, args: Vec<Arg>) -> Self {
        Packet::Message(Message {
            address: address.into(),
            args,
        })
    }
}

/// Decode one datagram.
pub fn decode(buf: &[u8]) -> Result<Packet, OscError> {
    decode_at(buf, 0)
}

fn decode_at(buf: &[u8], depth: usize) -> Result<Packet, OscError> {
    if buf.starts_with(BUNDLE_TAG) {
        decode_bundle(buf, depth)
    } else {
        decode_message(buf).map(Packet::Message)
    }
}

fn decode_message(buf: &[u8]) -> Result<Message, OscError> {
    let (address, rest) = read_string(buf, "address")?;
    if !address.starts_with('/') {
        return Err(OscError::BadAddress);
    }
    let (tags, mut rest) = read_string(rest, "type tags")?;
    let tags = tags.strip_prefix(',').ok_or(OscError::BadTypeTag)?;

    let mut args = Vec::with_capacity(tags.len());
    for tag in tags.chars() {
        let (arg, next) = read_arg(tag, rest)?;
        args.push(arg);
        rest = next;
    }

    Ok(Message { address, args })
}

fn decode_bundle(buf: &[u8], depth: usize) -> Result<Packet, OscError> {
    if depth >= MAX_BUNDLE_DEPTH {
        return Err(OscError::BundleTooDeep);
    }
    let rest = buf
        .get(BUNDLE_TAG.len()..)
        .ok_or(OscError::Truncated("bundle header"))?;
    let tag_bytes: [u8; 8] = rest
        .get(..8)
        .ok_or(OscError::Truncated("bundle timetag"))?
        .try_into()
        .expect("slice of 8");
    let timetag = u64::from_be_bytes(tag_bytes);

    let mut rest = &rest[8..];
    let mut packets = Vec::new();
    while !rest.is_empty() {
        let size = read_i32(rest)?;
        if size <= 0 {
            return Err(OscError::BadBundleSize(size));
        }
        let size = size as usize;
        rest = &rest[4..];
        let element = rest
            .get(..size)
            .ok_or(OscError::BadBundle(size, rest.len()))?;
        packets.push(decode_at(element, depth + 1)?);
        rest = &rest[size..];
    }

    Ok(Packet::Bundle(Bundle { timetag, packets }))
}

fn read_arg(tag: char, buf: &[u8]) -> Result<(Arg, &[u8]), OscError> {
    match tag {
        'i' => Ok((Arg::Int(read_i32(buf)?), &buf[4..])),
        'f' => Ok((Arg::Float(read_f32(buf)?), &buf[4..])),
        's' => {
            let (s, rest) = read_string(buf, "string argument")?;
            Ok((Arg::Str(s), rest))
        }
        'T' => Ok((Arg::Bool(true), buf)),
        'F' => Ok((Arg::Bool(false), buf)),
        'N' => Ok((Arg::Nil, buf)),
        other => Err(OscError::UnsupportedType(other)),
    }
}

fn read_i32(buf: &[u8]) -> Result<i32, OscError> {
    let bytes: [u8; 4] = buf
        .get(..4)
        .ok_or(OscError::Truncated("int32"))?
        .try_into()
        .expect("slice of 4");
    Ok(i32::from_be_bytes(bytes))
}

fn read_f32(buf: &[u8]) -> Result<f32, OscError> {
    let bytes: [u8; 4] = buf
        .get(..4)
        .ok_or(OscError::Truncated("float32"))?
        .try_into()
        .expect("slice of 4");
    Ok(f32::from_be_bytes(bytes))
}

fn read_string<'a>(buf: &'a [u8], what: &'static str) -> Result<(String, &'a [u8]), OscError> {
    let nul = buf
        .iter()
        .position(|b| *b == 0)
        .ok_or(OscError::Truncated(what))?;
    let text = std::str::from_utf8(&buf[..nul])
        .map_err(|_| OscError::BadUtf8(what))?
        .to_owned();
    let total = nul + 1 + pad4(nul + 1);
    if buf.len() < total {
        return Err(OscError::Truncated(what));
    }
    Ok((text, &buf[total..]))
}

/// Encode a packet. Our own values are always well-formed, so this cannot fail.
pub fn encode(packet: &Packet) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    encode_into(packet, &mut out);
    out
}

fn encode_into(packet: &Packet, out: &mut Vec<u8>) {
    match packet {
        Packet::Message(message) => {
            write_string(out, &message.address);

            let mut tags = String::with_capacity(message.args.len() + 1);
            tags.push(',');
            for arg in &message.args {
                tags.push(match arg {
                    Arg::Int(_) => 'i',
                    Arg::Float(_) => 'f',
                    Arg::Str(_) => 's',
                    Arg::Bool(true) => 'T',
                    Arg::Bool(false) => 'F',
                    Arg::Nil => 'N',
                });
            }
            write_string(out, &tags);

            for arg in &message.args {
                match arg {
                    Arg::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
                    Arg::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
                    Arg::Str(s) => write_string(out, s),
                    Arg::Bool(_) | Arg::Nil => {}
                }
            }
        }
        Packet::Bundle(bundle) => {
            out.extend_from_slice(BUNDLE_TAG);
            out.extend_from_slice(&bundle.timetag.to_be_bytes());
            for inner in &bundle.packets {
                let mut buf = Vec::new();
                encode_into(inner, &mut buf);
                out.extend_from_slice(&(buf.len() as i32).to_be_bytes());
                out.extend_from_slice(&buf);
            }
        }
    }
}

fn write_string(out: &mut Vec<u8>, s: &str) {
    let len = s.len();
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    out.resize(out.len() + pad4(len + 1), 0);
}

/// Padding needed after `len` bytes (including the terminator) to reach the
/// next multiple of four.
fn pad4(len: usize) -> usize {
    (4 - (len % 4)) % 4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(address: &str, args: Vec<Arg>) -> Packet {
        Packet::message(address, args)
    }

    #[test]
    fn encodes_vrchat_bool_exactly() {
        let packet = message("/avatar/parameters/pishock/onoroff", vec![Arg::Bool(true)]);
        let bytes = encode(&packet);

        // 34-byte address + NUL + 1 pad, then ",T" + NUL + 1 pad.
        assert_eq!(bytes.len(), 40);
        assert_eq!(&bytes[..36], b"/avatar/parameters/pishock/onoroff\0\0");
        assert_eq!(&bytes[36..], b",T\0\0");
        assert_eq!(decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn pads_short_strings_correctly() {
        let bytes = encode(&message("/a", vec![]));
        assert_eq!(bytes, b"/a\0\0,\0\0\0");
        assert_eq!(decode(&bytes).unwrap(), message("/a", vec![]));
    }

    #[test]
    fn bools_use_t_and_f_tags() {
        let bytes = encode(&message("/b", vec![Arg::Bool(true), Arg::Bool(false)]));
        assert!(bytes.ends_with(b",TF\0"));
        assert_eq!(
            decode(&bytes).unwrap(),
            message("/b", vec![Arg::Bool(true), Arg::Bool(false)])
        );
    }

    #[test]
    fn round_trips_every_supported_type() {
        let packet = message(
            "/avatar/parameters/pishock/funtype",
            vec![
                Arg::Int(2),
                Arg::Float(0.75),
                Arg::Str("hello".into()),
                Arg::Bool(true),
                Arg::Nil,
            ],
        );
        assert_eq!(decode(&encode(&packet)).unwrap(), packet);
    }

    #[test]
    fn round_trips_a_bundle() {
        let packet = Packet::Bundle(Bundle {
            timetag: 1,
            packets: vec![
                message("/x", vec![Arg::Int(1)]),
                message("/y", vec![Arg::Float(-0.5)]),
            ],
        });
        assert_eq!(decode(&encode(&packet)).unwrap(), packet);
    }

    #[test]
    fn truncated_input_never_panics() {
        let bytes = encode(&message(
            "/avatar/parameters/pishock/randomnum",
            vec![Arg::Float(0.25)],
        ));
        for n in 0..bytes.len() {
            let _ = decode(&bytes[..n]);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        // Small deterministic LCG; no dependency needed for a smear test.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..5_000 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let len = (state >> 33) as usize % 64;
            let buf: Vec<u8> = (0..len)
                .map(|i| ((state >> (i % 8 * 8)) & 0xff) as u8)
                .collect();
            let _ = decode(&buf);
        }
    }

    #[test]
    fn rejects_missing_address_slash() {
        assert_eq!(decode(b"bad\0,T\0\0\0").unwrap_err(), OscError::BadAddress);
    }

    #[test]
    fn rejects_unsupported_argument_type() {
        let mut bytes = encode(&message("/d", vec![]));
        let tags_at = bytes
            .iter()
            .position(|b| *b == b',')
            .expect("tag string present");
        bytes[tags_at + 1] = b'd';
        bytes.extend_from_slice(&0f64.to_be_bytes());
        assert_eq!(decode(&bytes).unwrap_err(), OscError::UnsupportedType('d'));
    }

    #[test]
    fn stops_at_excessive_bundle_nesting() {
        let mut packet = message("/deep", vec![]);
        for _ in 0..MAX_BUNDLE_DEPTH + 2 {
            packet = Packet::Bundle(Bundle {
                timetag: 0,
                packets: vec![packet],
            });
        }
        assert_eq!(
            decode(&encode(&packet)).unwrap_err(),
            OscError::BundleTooDeep
        );
    }

    #[test]
    fn rejects_a_bundle_element_larger_than_the_datagram() {
        let mut bytes = Vec::from(BUNDLE_TAG);
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.extend_from_slice(&999i32.to_be_bytes());
        assert!(matches!(decode(&bytes), Err(OscError::BadBundle(999, 0))));
    }
}
