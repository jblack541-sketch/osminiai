//! Minimal, zero-dependency D-Bus 1.0 session bus client for Linux Wayland
//! `xdg-desktop-portal` calls.
//!
//! Speaks the D-Bus binary wire protocol directly over the session Unix socket
//! (`DBUS_SESSION_BUS_ADDRESS` / `$XDG_RUNTIME_DIR/bus`) so that a persistent
//! unique bus name (`:1.xx`) is kept alive across `CreateSession` ->
//! `SelectDevices` -> `Start` -> `Notify*` calls and receives unicast
//! `org.freedesktop.portal.Request::Response` signals reliably.

use crate::{OsMiniError as E, Result};
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::{
    collections::VecDeque,
    io::{ErrorKind, Read, Write},
    os::unix::{
        io::FromRawFd,
        net::UnixStream,
    },
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) const MSG_METHOD_CALL: u8 = 1;
pub(super) const MSG_METHOD_RETURN: u8 = 2;
pub(super) const MSG_ERROR: u8 = 3;
pub(super) const MSG_SIGNAL: u8 = 4;

const HDR_PATH: u8 = 1;
const HDR_INTERFACE: u8 = 2;
const HDR_MEMBER: u8 = 3;
const HDR_ERROR_NAME: u8 = 4;
const HDR_REPLY_SERIAL: u8 = 5;
const HDR_DESTINATION: u8 = 6;
const HDR_SENDER: u8 = 7;
const HDR_SIGNATURE: u8 = 8;

#[cfg(target_os = "linux")]
const MAX_HEADER_FIELDS_BYTES: usize = 16 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum DbusValue {
    Byte(u8),
    Bool(bool),
    Int16(i16),
    Uint16(u16),
    Int32(i32),
    Uint32(u32),
    Int64(i64),
    Uint64(u64),
    Double(f64),
    String(String),
    ObjectPath(String),
    Signature(String),
    Variant(Box<DbusValue>),
    Array(String, Vec<DbusValue>),
    Struct(Vec<DbusValue>),
    DictEntry(Box<DbusValue>, Box<DbusValue>),
}

impl DbusValue {
    pub(super) fn signature(&self) -> String {
        match self {
            Self::Byte(_) => "y".into(),
            Self::Bool(_) => "b".into(),
            Self::Int16(_) => "n".into(),
            Self::Uint16(_) => "q".into(),
            Self::Int32(_) => "i".into(),
            Self::Uint32(_) => "u".into(),
            Self::Int64(_) => "x".into(),
            Self::Uint64(_) => "t".into(),
            Self::Double(_) => "d".into(),
            Self::String(_) => "s".into(),
            Self::ObjectPath(_) => "o".into(),
            Self::Signature(_) => "g".into(),
            Self::Variant(_) => "v".into(),
            Self::Array(elem_sig, _) => format!("a{elem_sig}"),
            Self::Struct(fields) => {
                let mut s = String::from("(");
                for f in fields {
                    s.push_str(&f.signature());
                }
                s.push(')');
                s
            }
            Self::DictEntry(k, v) => format!("{{{}{}}}", k.signature(), v.signature()),
        }
    }

    pub(super) fn dict_sv(entries: Vec<(&str, DbusValue)>) -> Self {
        let items = entries
            .into_iter()
            .map(|(k, v)| {
                DbusValue::DictEntry(
                    Box::new(DbusValue::String(k.to_owned())),
                    Box::new(DbusValue::Variant(Box::new(v))),
                )
            })
            .collect();
        DbusValue::Array("{sv}".into(), items)
    }

    pub(super) fn unwrap_variant(&self) -> &DbusValue {
        match self {
            Self::Variant(inner) => inner.unwrap_variant(),
            other => other,
        }
    }

    pub(super) fn as_str(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Self::String(s) | Self::ObjectPath(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(super) fn as_u32(&self) -> Option<u32> {
        match self.unwrap_variant() {
            Self::Uint32(v) => Some(*v),
            _ => None,
        }
    }

    pub(super) fn as_i32(&self) -> Option<i32> {
        match self.unwrap_variant() {
            Self::Int32(v) => Some(*v),
            _ => None,
        }
    }

    pub(super) fn as_dict_sv(&self) -> Option<BTreeMap<String, DbusValue>> {
        let Self::Array(_, items) = self.unwrap_variant() else {
            return None;
        };
        let mut map = BTreeMap::new();
        for item in items {
            if let Self::DictEntry(k, v) = item {
                if let Some(key) = k.as_str() {
                    map.insert(key.to_owned(), v.unwrap_variant().clone());
                }
            }
        }
        Some(map)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct DbusMessage {
    pub msg_type: u8,
    #[cfg_attr(not(test), allow(dead_code))]
    pub serial: u32,
    pub reply_serial: Option<u32>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub destination: Option<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub sender: Option<String>,
    pub body: Vec<DbusValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BusAddress {
    UnixPath(String),
    UnixAbstract(String),
}

fn percent_decode_bytes(input: &str) -> Result<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(E::Invalid("truncated percent escape in D-Bus address".into()));
            }
            let hex_pair = &input[i + 1..i + 3];
            let val = u8::from_str_radix(hex_pair, 16)
                .map_err(|_| E::Invalid("invalid percent escape in D-Bus address".into()))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

pub(super) fn parse_bus_addresses(raw: &str) -> Vec<BusAddress> {
    let mut out = Vec::new();
    for entry in raw.split(';') {
        let entry = entry.trim();
        let Some(rest) = entry.strip_prefix("unix:") else {
            continue;
        };
        let mut path = None;
        let mut abstract_name = None;
        for kv in rest.split(',') {
            let Some((k, v)) = kv.split_once('=') else {
                continue;
            };
            match k.trim() {
                "path" => {
                    if let Ok(decoded) = percent_decode_bytes(v.trim()) {
                        if let Ok(s) = String::from_utf8(decoded) {
                            if !s.is_empty() && !s.contains('\0') {
                                path = Some(s);
                            }
                        }
                    }
                }
                "abstract" => {
                    if let Ok(decoded) = percent_decode_bytes(v.trim()) {
                        if let Ok(s) = String::from_utf8(decoded) {
                            if !s.is_empty() && !s.contains('\0') {
                                abstract_name = Some(s);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(p) = path {
            out.push(BusAddress::UnixPath(p));
        } else if let Some(a) = abstract_name {
            out.push(BusAddress::UnixAbstract(a));
        }
    }
    out
}

pub(super) fn sender_token_from_unique_name(unique_name: &str) -> String {
    unique_name
        .trim()
        .trim_start_matches(':')
        .replace('.', "_")
}

fn align_up(offset: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (offset + align - 1) & !(align - 1)
}

fn sig_alignment(sig: &str) -> Result<usize> {
    match sig.as_bytes().first().copied() {
        Some(b'y' | b'g' | b'v') => Ok(1),
        Some(b'n' | b'q') => Ok(2),
        Some(b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h') => Ok(4),
        Some(b'x' | b't' | b'd' | b'(' | b'{') => Ok(8),
        _ => Err(E::msg(format!("invalid D-Bus type signature: '{sig}'"))),
    }
}

fn split_complete_type(sig: &str) -> Result<(&str, &str)> {
    let bytes = sig.as_bytes();
    if bytes.is_empty() {
        return Err(E::msg("unexpected empty D-Bus signature"));
    }
    match bytes[0] {
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g'
        | b'v' | b'h' => Ok((&sig[..1], &sig[1..])),
        b'a' => {
            let (elem, rest) = split_complete_type(&sig[1..])?;
            Ok((&sig[..1 + elem.len()], rest))
        }
        b'(' | b'{' => {
            let open = bytes[0];
            let close = if open == b'(' { b')' } else { b'}' };
            let mut depth = 0usize;
            for (idx, &b) in bytes.iter().enumerate() {
                if b == open {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                    if depth == 0 {
                        return Ok((&sig[..=idx], &sig[idx + 1..]));
                    }
                }
            }
            Err(E::msg(format!("unclosed container in D-Bus signature: '{sig}'")))
        }
        _ => Err(E::msg(format!("unsupported D-Bus type signature: '{sig}'"))),
    }
}

fn pad_to(buf: &mut Vec<u8>, align: usize) {
    let target = align_up(buf.len(), align);
    buf.resize(target, 0);
}

pub(super) fn marshal_value(buf: &mut Vec<u8>, val: &DbusValue) -> Result<()> {
    match val {
        DbusValue::Byte(v) => buf.push(*v),
        DbusValue::Bool(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&(if *v { 1u32 } else { 0u32 }).to_le_bytes());
        }
        DbusValue::Int16(v) => {
            pad_to(buf, 2);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusValue::Uint16(v) => {
            pad_to(buf, 2);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusValue::Int32(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusValue::Uint32(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusValue::Int64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusValue::Uint64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusValue::Double(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusValue::String(s) | DbusValue::ObjectPath(s) => {
            if s.as_bytes().contains(&0) {
                return Err(E::Invalid("NUL byte in D-Bus string".into()));
            }
            let len = u32::try_from(s.len()).map_err(|_| E::msg("D-Bus string too long"))?;
            pad_to(buf, 4);
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
            buf.push(0);
        }
        DbusValue::Signature(s) => {
            if s.as_bytes().contains(&0) {
                return Err(E::Invalid("NUL byte in D-Bus signature".into()));
            }
            let len = u8::try_from(s.len()).map_err(|_| E::msg("D-Bus signature too long"))?;
            buf.push(len);
            buf.extend_from_slice(s.as_bytes());
            buf.push(0);
        }
        DbusValue::Variant(inner) => {
            let sig = inner.signature();
            marshal_value(buf, &DbusValue::Signature(sig))?;
            marshal_value(buf, inner)?;
        }
        DbusValue::Array(elem_sig, items) => {
            let elem_align = sig_alignment(elem_sig)?;
            pad_to(buf, 4);
            let len_pos = buf.len();
            buf.extend_from_slice(&0u32.to_le_bytes());
            // D-Bus spec: pad to element alignment even when the array is empty.
            pad_to(buf, elem_align);
            let data_start = buf.len();
            for item in items {
                marshal_value(buf, item)?;
            }
            let byte_len =
                u32::try_from(buf.len() - data_start).map_err(|_| E::msg("D-Bus array too large"))?;
            buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
        }
        DbusValue::Struct(fields) => {
            pad_to(buf, 8);
            for f in fields {
                marshal_value(buf, f)?;
            }
        }
        DbusValue::DictEntry(k, v) => {
            pad_to(buf, 8);
            marshal_value(buf, k)?;
            marshal_value(buf, v)?;
        }
    }
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    big_endian: bool,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], big_endian: bool) -> Self {
        Self {
            data,
            pos: 0,
            big_endian,
        }
    }

    fn align(&mut self, align: usize) -> Result<()> {
        let next = align_up(self.pos, align);
        if next > self.data.len() {
            return Err(E::msg("truncated D-Bus payload while aligning"));
        }
        self.pos = next;
        Ok(())
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| E::msg("D-Bus length overflow"))?;
        if end > self.data.len() {
            return Err(E::msg("truncated D-Bus payload"));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16> {
        self.align(2)?;
        let b: [u8; 2] = self.read_bytes(2)?.try_into().unwrap();
        Ok(if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn read_i16(&mut self) -> Result<i16> {
        Ok(self.read_u16()? as i16)
    }

    fn read_u32(&mut self) -> Result<u32> {
        self.align(4)?;
        let b: [u8; 4] = self.read_bytes(4)?.try_into().unwrap();
        Ok(if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }

    fn read_i32(&mut self) -> Result<i32> {
        Ok(self.read_u32()? as i32)
    }

    fn read_u64(&mut self) -> Result<u64> {
        self.align(8)?;
        let b: [u8; 8] = self.read_bytes(8)?.try_into().unwrap();
        Ok(if self.big_endian {
            u64::from_be_bytes(b)
        } else {
            u64::from_le_bytes(b)
        })
    }

    fn read_i64(&mut self) -> Result<i64> {
        Ok(self.read_u64()? as i64)
    }

    fn read_f64(&mut self) -> Result<f64> {
        Ok(f64::from_bits(self.read_u64()?))
    }

    fn read_string(&mut self) -> Result<String> {
        let len = self.read_u32()? as usize;
        let bytes = self.read_bytes(len)?;
        let nul = self.read_u8()?;
        if nul != 0 {
            return Err(E::msg("D-Bus string missing NUL terminator"));
        }
        String::from_utf8(bytes.to_vec())
            .map_err(|_| E::msg("invalid UTF-8 in D-Bus string"))
    }

    fn read_signature(&mut self) -> Result<String> {
        let len = self.read_u8()? as usize;
        let bytes = self.read_bytes(len)?;
        let nul = self.read_u8()?;
        if nul != 0 {
            return Err(E::msg("D-Bus signature missing NUL terminator"));
        }
        String::from_utf8(bytes.to_vec())
            .map_err(|_| E::msg("invalid ASCII in D-Bus signature"))
    }

    fn read_value(&mut self, sig: &str) -> Result<DbusValue> {
        let bytes = sig.as_bytes();
        if bytes.is_empty() {
            return Err(E::msg("empty D-Bus type signature"));
        }
        match bytes[0] {
            b'y' => Ok(DbusValue::Byte(self.read_u8()?)),
            b'b' => Ok(DbusValue::Bool(self.read_u32()? != 0)),
            b'n' => Ok(DbusValue::Int16(self.read_i16()?)),
            b'q' => Ok(DbusValue::Uint16(self.read_u16()?)),
            b'i' => Ok(DbusValue::Int32(self.read_i32()?)),
            b'u' => Ok(DbusValue::Uint32(self.read_u32()?)),
            b'x' => Ok(DbusValue::Int64(self.read_i64()?)),
            b't' => Ok(DbusValue::Uint64(self.read_u64()?)),
            b'd' => Ok(DbusValue::Double(self.read_f64()?)),
            b's' => Ok(DbusValue::String(self.read_string()?)),
            b'o' => Ok(DbusValue::ObjectPath(self.read_string()?)),
            b'g' => Ok(DbusValue::Signature(self.read_signature()?)),
            b'h' => Ok(DbusValue::Uint32(self.read_u32()?)),
            b'v' => {
                let inner_sig = self.read_signature()?;
                let (first, rest) = split_complete_type(&inner_sig)?;
                if !rest.is_empty() {
                    return Err(E::msg(format!(
                        "D-Bus variant must contain a single complete type, got '{inner_sig}'"
                    )));
                }
                let inner = self.read_value(first)?;
                Ok(DbusValue::Variant(Box::new(inner)))
            }
            b'a' => {
                let elem_sig = &sig[1..];
                let elem_align = sig_alignment(elem_sig)?;
                let byte_len = self.read_u32()? as usize;
                self.align(elem_align)?;
                let end = self
                    .pos
                    .checked_add(byte_len)
                    .ok_or_else(|| E::msg("D-Bus array length overflow"))?;
                if end > self.data.len() {
                    return Err(E::msg("truncated D-Bus array"));
                }
                let mut items = Vec::new();
                while self.pos < end {
                    items.push(self.read_value(elem_sig)?);
                }
                if self.pos != end {
                    return Err(E::msg("D-Bus array element overran declared byte length"));
                }
                Ok(DbusValue::Array(elem_sig.to_owned(), items))
            }
            b'(' => {
                let inner = sig
                    .strip_prefix('(')
                    .and_then(|s| s.strip_suffix(')'))
                    .ok_or_else(|| E::msg("malformed D-Bus struct signature"))?;
                self.align(8)?;
                let mut fields = Vec::new();
                let mut rest = inner;
                while !rest.is_empty() {
                    let (field_sig, next) = split_complete_type(rest)?;
                    fields.push(self.read_value(field_sig)?);
                    rest = next;
                }
                Ok(DbusValue::Struct(fields))
            }
            b'{' => {
                let inner = sig
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .ok_or_else(|| E::msg("malformed D-Bus dict entry signature"))?;
                self.align(8)?;
                let (k_sig, rest) = split_complete_type(inner)?;
                let (v_sig, tail) = split_complete_type(rest)?;
                if !tail.is_empty() {
                    return Err(E::msg("extra types in D-Bus dict entry signature"));
                }
                let k = self.read_value(k_sig)?;
                let v = self.read_value(v_sig)?;
                Ok(DbusValue::DictEntry(Box::new(k), Box::new(v)))
            }
            _ => Err(E::msg(format!("unsupported D-Bus type signature: '{sig}'"))),
        }
    }
}

pub(super) fn encode_message(
    msg_type: u8,
    serial: u32,
    destination: Option<&str>,
    path: Option<&str>,
    interface: Option<&str>,
    member: Option<&str>,
    args: &[DbusValue],
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut body_sig = String::new();
    for arg in args {
        body_sig.push_str(&arg.signature());
        marshal_value(&mut body, arg)?;
    }

    let mut fields = Vec::new();
    if let Some(p) = path {
        fields.push(DbusValue::Struct(vec![
            DbusValue::Byte(HDR_PATH),
            DbusValue::Variant(Box::new(DbusValue::ObjectPath(p.to_owned()))),
        ]));
    }
    if let Some(i) = interface {
        fields.push(DbusValue::Struct(vec![
            DbusValue::Byte(HDR_INTERFACE),
            DbusValue::Variant(Box::new(DbusValue::String(i.to_owned()))),
        ]));
    }
    if let Some(m) = member {
        fields.push(DbusValue::Struct(vec![
            DbusValue::Byte(HDR_MEMBER),
            DbusValue::Variant(Box::new(DbusValue::String(m.to_owned()))),
        ]));
    }
    if let Some(d) = destination {
        fields.push(DbusValue::Struct(vec![
            DbusValue::Byte(HDR_DESTINATION),
            DbusValue::Variant(Box::new(DbusValue::String(d.to_owned()))),
        ]));
    }
    if !body_sig.is_empty() {
        fields.push(DbusValue::Struct(vec![
            DbusValue::Byte(HDR_SIGNATURE),
            DbusValue::Variant(Box::new(DbusValue::Signature(body_sig))),
        ]));
    }

    let body_len = u32::try_from(body.len()).map_err(|_| E::msg("D-Bus body too large"))?;
    let mut msg = Vec::with_capacity(64 + body.len());
    msg.push(b'l');
    msg.push(msg_type);
    msg.push(0); // flags
    msg.push(1); // protocol version
    msg.extend_from_slice(&body_len.to_le_bytes());
    msg.extend_from_slice(&serial.to_le_bytes());
    marshal_value(&mut msg, &DbusValue::Array("(yv)".into(), fields))?;
    pad_to(&mut msg, 8);
    msg.extend_from_slice(&body);
    Ok(msg)
}

pub(super) fn decode_message(bytes: &[u8]) -> Result<DbusMessage> {
    if bytes.len() < 16 {
        return Err(E::msg("truncated D-Bus message header"));
    }
    let big_endian = match bytes[0] {
        b'l' => false,
        b'B' => true,
        other => {
            return Err(E::msg(format!(
                "invalid D-Bus endianness byte: 0x{other:02x}"
            )))
        }
    };
    let msg_type = bytes[1];
    let proto_ver = bytes[3];
    if proto_ver != 1 {
        return Err(E::msg(format!(
            "unsupported D-Bus protocol version: {proto_ver}"
        )));
    }

    let mut hdr_reader = Reader::new(bytes, big_endian);
    hdr_reader.pos = 4;
    let body_len = hdr_reader.read_u32()? as usize;
    let serial = hdr_reader.read_u32()?;
    let fields_val = hdr_reader.read_value("a(yv)")?;
    hdr_reader.align(8)?;
    let body_start = hdr_reader.pos;
    if body_start + body_len > bytes.len() {
        return Err(E::msg("truncated D-Bus message body"));
    }

    let mut reply_serial = None;
    let mut path = None;
    let mut interface = None;
    let mut member = None;
    let mut error_name = None;
    let mut destination = None;
    let mut sender = None;
    let mut signature = String::new();

    if let DbusValue::Array(_, entries) = fields_val {
        for entry in entries {
            if let DbusValue::Struct(mut pair) = entry {
                if pair.len() != 2 {
                    continue;
                }
                let val = pair.pop().unwrap();
                let code = match pair.pop().unwrap() {
                    DbusValue::Byte(c) => c,
                    _ => continue,
                };
                match code {
                    HDR_PATH => path = val.as_str().map(str::to_owned),
                    HDR_INTERFACE => interface = val.as_str().map(str::to_owned),
                    HDR_MEMBER => member = val.as_str().map(str::to_owned),
                    HDR_ERROR_NAME => error_name = val.as_str().map(str::to_owned),
                    HDR_REPLY_SERIAL => reply_serial = val.as_u32(),
                    HDR_DESTINATION => destination = val.as_str().map(str::to_owned),
                    HDR_SENDER => sender = val.as_str().map(str::to_owned),
                    HDR_SIGNATURE => {
                        if let DbusValue::Signature(s) = val.unwrap_variant() {
                            signature = s.clone();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let mut body = Vec::new();
    if !signature.is_empty() {
        let mut body_reader = Reader::new(&bytes[body_start..body_start + body_len], big_endian);
        let mut rest = signature.as_str();
        while !rest.is_empty() {
            let (ty, next) = split_complete_type(rest)?;
            body.push(body_reader.read_value(ty)?);
            rest = next;
        }
    }

    Ok(DbusMessage {
        msg_type,
        serial,
        reply_serial,
        path,
        interface,
        member,
        error_name,
        destination,
        sender,
        body,
    })
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(super) struct DbusCallError {
    pub error_name: String,
    pub message: String,
}

#[cfg(target_os = "linux")]
impl std::fmt::Display for DbusCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            write!(f, "{}", self.error_name)
        } else {
            write!(f, "{}: {}", self.error_name, self.message)
        }
    }
}

#[cfg(target_os = "linux")]
fn connect_abstract_unix(name: &str) -> std::io::Result<UnixStream> {
    let name_bytes = name.as_bytes();
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let max_len = addr.sun_path.len().saturating_sub(1);
    if name_bytes.len() > max_len {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "abstract Unix socket name too long",
        ));
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    addr.sun_path[0] = 0;
    for (i, &b) in name_bytes.iter().enumerate() {
        addr.sun_path[i + 1] = b as libc::c_char;
    }
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let path_offset = std::mem::offset_of!(libc::sockaddr_un, sun_path);
    let addr_len = (path_offset + 1 + name_bytes.len()) as libc::socklen_t;
    let rc = unsafe {
        libc::connect(
            fd,
            (&addr as *const libc::sockaddr_un).cast::<libc::sockaddr>(),
            addr_len,
        )
    };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(err);
    }
    Ok(unsafe { UnixStream::from_raw_fd(fd) })
}

#[cfg(target_os = "linux")]
fn connect_bus_address(addr: &BusAddress) -> std::io::Result<UnixStream> {
    match addr {
        BusAddress::UnixPath(p) => UnixStream::connect(p),
        BusAddress::UnixAbstract(name) => connect_abstract_unix(name),
    }
}

#[cfg(target_os = "linux")]
fn read_crlf_line(stream: &mut UnixStream) -> Result<String> {
    let mut line = Vec::with_capacity(64);
    let mut byte = [0u8; 1];
    loop {
        stream
            .read_exact(&mut byte)
            .map_err(|e| E::msg(format!("D-Bus SASL read failed: {e}")))?;
        line.push(byte[0]);
        if line.len() > 4096 {
            return Err(E::msg("D-Bus SASL line too long"));
        }
        if line.ends_with(b"\r\n") {
            line.truncate(line.len() - 2);
            return String::from_utf8(line)
                .map_err(|_| E::msg("invalid UTF-8 in D-Bus SASL reply"));
        }
    }
}

#[cfg(target_os = "linux")]
fn sasl_authenticate(stream: &mut UnixStream) -> Result<()> {
    stream
        .write_all(&[0u8])
        .map_err(|e| E::msg(format!("failed sending D-Bus credential byte: {e}")))?;
    let uid = unsafe { libc::geteuid() };
    let uid_hex = hex::encode(uid.to_string().as_bytes());
    let auth_cmd = format!("AUTH EXTERNAL {uid_hex}\r\n");
    stream
        .write_all(auth_cmd.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| E::msg(format!("failed sending D-Bus AUTH EXTERNAL: {e}")))?;

    let reply = read_crlf_line(stream)?;
    if reply.starts_with("OK ") {
        stream
            .write_all(b"BEGIN\r\n")
            .and_then(|_| stream.flush())
            .map_err(|e| E::msg(format!("failed sending D-Bus BEGIN: {e}")))?;
        return Ok(());
    }
    if reply.starts_with("DATA") {
        let data_cmd = format!("DATA {uid_hex}\r\n");
        stream
            .write_all(data_cmd.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|e| E::msg(format!("failed sending D-Bus SASL DATA: {e}")))?;
        let reply2 = read_crlf_line(stream)?;
        if reply2.starts_with("OK ") {
            stream
                .write_all(b"BEGIN\r\n")
                .and_then(|_| stream.flush())
                .map_err(|e| E::msg(format!("failed sending D-Bus BEGIN: {e}")))?;
            return Ok(());
        }
    }
    // Fallback to ANONYMOUS if EXTERNAL was rejected (rare test buses).
    stream
        .write_all(b"AUTH ANONYMOUS\r\n")
        .and_then(|_| stream.flush())
        .map_err(|e| E::msg(format!("failed sending D-Bus AUTH ANONYMOUS: {e}")))?;
    let anon_reply = read_crlf_line(stream)?;
    if anon_reply.starts_with("OK ") {
        stream
            .write_all(b"BEGIN\r\n")
            .and_then(|_| stream.flush())
            .map_err(|e| E::msg(format!("failed sending D-Bus BEGIN: {e}")))?;
        return Ok(());
    }
    Err(E::msg(format!(
        "D-Bus session bus authentication rejected: {reply}"
    )))
}

#[cfg(target_os = "linux")]
fn is_relevant_portal_signal(msg: &DbusMessage) -> bool {
    matches!(
        (msg.interface.as_deref(), msg.member.as_deref()),
        (Some("org.freedesktop.portal.Request"), Some("Response"))
            | (Some("org.freedesktop.portal.Session"), Some("Closed"))
    )
}

#[cfg(target_os = "linux")]
pub(super) struct DbusConnection {
    stream: UnixStream,
    next_serial: u32,
    unique_name: String,
    pending_signals: VecDeque<DbusMessage>,
}

#[cfg(target_os = "linux")]
impl DbusConnection {
    pub(super) fn connect_session() -> Result<Self> {
        let mut candidates = Vec::new();
        if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
            candidates.extend(parse_bus_addresses(&addr));
        }
        if candidates.is_empty() {
            if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
                let bus_path = PathBuf::from(runtime_dir).join("bus");
                if let Some(s) = bus_path.to_str() {
                    candidates.push(BusAddress::UnixPath(s.to_owned()));
                }
            }
        }
        if candidates.is_empty() {
            return Err(E::msg(
                "No D-Bus session bus found (DBUS_SESSION_BUS_ADDRESS is unset and $XDG_RUNTIME_DIR/bus is unavailable); cannot contact org.freedesktop.portal.Desktop.",
            ));
        }

        let mut last_err = None;
        let mut connected = None;
        for addr in &candidates {
            match connect_bus_address(addr) {
                Ok(s) => {
                    connected = Some(s);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let mut stream = connected.ok_or_else(|| {
            E::msg(format!(
                "Failed to connect to D-Bus session bus for org.freedesktop.portal.Desktop: {}",
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "no reachable unix address".into())
            ))
        })?;

        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        sasl_authenticate(&mut stream)?;

        let mut conn = Self {
            stream,
            next_serial: 1,
            unique_name: String::new(),
            pending_signals: VecDeque::new(),
        };
        let hello = conn
            .call_method_raw(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "Hello",
                &[],
                Duration::from_secs(5),
            )
            .map_err(|e| E::msg(format!("D-Bus Hello failed: {e}")))?;
        conn.unique_name = hello
            .first()
            .and_then(DbusValue::as_str)
            .ok_or_else(|| E::msg("D-Bus Hello did not return a unique bus name"))?
            .to_owned();
        Ok(conn)
    }

    pub(super) fn sender_token(&self) -> String {
        sender_token_from_unique_name(&self.unique_name)
    }

    fn alloc_serial(&mut self) -> u32 {
        let s = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        s
    }

    fn read_one_message(&mut self, timeout: Duration) -> std::result::Result<DbusMessage, std::io::Error> {
        let _ = self.stream.set_read_timeout(Some(timeout.max(Duration::from_millis(50))));
        let mut fixed = [0u8; 16];
        self.stream.read_exact(&mut fixed)?;
        let big_endian = match fixed[0] {
            b'l' => false,
            b'B' => true,
            _ => {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid D-Bus message endianness",
                ))
            }
        };
        let read_u32 = |slice: &[u8]| -> usize {
            let b: [u8; 4] = slice.try_into().unwrap();
            (if big_endian {
                u32::from_be_bytes(b)
            } else {
                u32::from_le_bytes(b)
            }) as usize
        };
        let body_len = read_u32(&fixed[4..8]);
        let fields_len = read_u32(&fixed[12..16]);
        if fields_len > MAX_HEADER_FIELDS_BYTES || body_len > MAX_BODY_BYTES {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "D-Bus message exceeds size limit",
            ));
        }
        let header_total = align_up(16 + fields_len, 8);
        let remaining = (header_total - 16) + body_len;
        let mut full = vec![0u8; 16 + remaining];
        full[..16].copy_from_slice(&fixed);
        if remaining > 0 {
            let _ = self
                .stream
                .set_read_timeout(Some(timeout.max(Duration::from_secs(5))));
            self.stream.read_exact(&mut full[16..])?;
        }
        decode_message(&full)
            .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e.to_string()))
    }

    pub(super) fn call_method_raw(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        args: &[DbusValue],
        timeout: Duration,
    ) -> std::result::Result<Vec<DbusValue>, DbusCallError> {
        let serial = self.alloc_serial();
        let bytes = encode_message(
            MSG_METHOD_CALL,
            serial,
            Some(destination),
            Some(path),
            Some(interface),
            Some(member),
            args,
        )
        .map_err(|e| DbusCallError {
            error_name: "local.EncodeError".into(),
            message: e.to_string(),
        })?;
        self.stream
            .write_all(&bytes)
            .and_then(|_| self.stream.flush())
            .map_err(|e| DbusCallError {
                error_name: "local.IoError".into(),
                message: format!("failed writing D-Bus call {interface}.{member}: {e}"),
            })?;

        let deadline = Instant::now() + timeout;
        loop {
            let now_inst = Instant::now();
            if now_inst >= deadline {
                return Err(DbusCallError {
                    error_name: "org.freedesktop.DBus.Error.NoReply".into(),
                    message: format!("timed out waiting for {interface}.{member} reply"),
                });
            }
            let remaining = deadline.saturating_duration_since(now_inst);
            let msg = self.read_one_message(remaining).map_err(|e| DbusCallError {
                error_name: if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                    "org.freedesktop.DBus.Error.NoReply".into()
                } else {
                    "local.IoError".into()
                },
                message: format!("D-Bus read error for {interface}.{member}: {e}"),
            })?;
            if msg.msg_type == MSG_SIGNAL {
                if is_relevant_portal_signal(&msg) {
                    self.pending_signals.push_back(msg);
                }
                continue;
            }
            if msg.reply_serial != Some(serial) {
                continue;
            }
            match msg.msg_type {
                MSG_METHOD_RETURN => return Ok(msg.body),
                MSG_ERROR => {
                    let error_name = msg
                        .error_name
                        .unwrap_or_else(|| "org.freedesktop.DBus.Error.Failed".into());
                    let message = msg
                        .body
                        .first()
                        .and_then(DbusValue::as_str)
                        .unwrap_or("")
                        .to_owned();
                    return Err(DbusCallError {
                        error_name,
                        message,
                    });
                }
                _ => continue,
            }
        }
    }

    pub(super) fn add_match(&mut self, rule: &str) -> Result<()> {
        self.call_method_raw(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
            &[DbusValue::String(rule.to_owned())],
            Duration::from_secs(5),
        )
        .map(|_| ())
        .map_err(|e| E::msg(format!("D-Bus AddMatch failed: {e}")))
    }

    pub(super) fn remove_match(&mut self, rule: &str) {
        let _ = self.call_method_raw(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RemoveMatch",
            &[DbusValue::String(rule.to_owned())],
            Duration::from_secs(2),
        );
    }

    pub(super) fn wait_for_signal<F>(
        &mut self,
        timeout: Duration,
        mut matches: F,
    ) -> Result<DbusMessage>
    where
        F: FnMut(&DbusMessage) -> bool,
    {
        if let Some(pos) = self.pending_signals.iter().position(&mut matches) {
            return Ok(self.pending_signals.remove(pos).unwrap());
        }
        let deadline = Instant::now() + timeout;
        loop {
            let now_inst = Instant::now();
            if now_inst >= deadline {
                return Err(E::msg(
                    "Timed out waiting for xdg-desktop-portal Request::Response signal",
                ));
            }
            let remaining = deadline
                .saturating_duration_since(now_inst)
                .min(Duration::from_millis(500));
            match self.read_one_message(remaining) {
                Ok(msg) => {
                    if msg.msg_type == MSG_SIGNAL && matches(&msg) {
                        return Ok(msg);
                    }
                    if msg.msg_type == MSG_SIGNAL && is_relevant_portal_signal(&msg) {
                        self.pending_signals.push_back(msg);
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    continue;
                }
                Err(e) => {
                    return Err(E::msg(format!(
                        "D-Bus connection error while waiting for portal signal: {e}"
                    )));
                }
            }
        }
    }

    /// Reads any already-queued signals without blocking and returns true if a
    /// `org.freedesktop.portal.Session::Closed` signal for `session_path` arrived
    /// (or if the underlying socket has disconnected).
    pub(super) fn session_was_closed(&mut self, session_path: &str) -> bool {
        let mut closed = false;
        let _ = self.stream.set_nonblocking(true);
        loop {
            let mut fixed = [0u8; 16];
            match self.stream.read(&mut fixed) {
                Ok(0) => {
                    closed = true;
                    break;
                }
                Ok(n) => {
                    let _ = self.stream.set_nonblocking(false);
                    let _ = self.stream.set_read_timeout(Some(Duration::from_secs(2)));
                    if n < 16 && self.stream.read_exact(&mut fixed[n..]).is_err() {
                        closed = true;
                        break;
                    }
                    let big_endian = match fixed[0] {
                        b'l' => false,
                        b'B' => true,
                        _ => {
                            closed = true;
                            break;
                        }
                    };
                    let read_u32 = |slice: &[u8]| -> usize {
                        let b: [u8; 4] = slice.try_into().unwrap();
                        (if big_endian {
                            u32::from_be_bytes(b)
                        } else {
                            u32::from_le_bytes(b)
                        }) as usize
                    };
                    let body_len = read_u32(&fixed[4..8]);
                    let fields_len = read_u32(&fixed[12..16]);
                    if fields_len > MAX_HEADER_FIELDS_BYTES || body_len > MAX_BODY_BYTES {
                        closed = true;
                        break;
                    }
                    let header_total = align_up(16 + fields_len, 8);
                    let remaining = (header_total - 16) + body_len;
                    let mut full = vec![0u8; 16 + remaining];
                    full[..16].copy_from_slice(&fixed);
                    if remaining > 0 && self.stream.read_exact(&mut full[16..]).is_err() {
                        closed = true;
                        break;
                    }
                    if let Ok(msg) = decode_message(&full) {
                        if msg.msg_type == MSG_SIGNAL && is_relevant_portal_signal(&msg) {
                            self.pending_signals.push_back(msg);
                        }
                    }
                    let _ = self.stream.set_nonblocking(true);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        let _ = self.stream.set_nonblocking(false);
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(10)));

        if closed {
            return true;
        }
        if let Some(pos) = self.pending_signals.iter().position(|m| {
            m.interface.as_deref() == Some("org.freedesktop.portal.Session")
                && m.member.as_deref() == Some("Closed")
                && m.path.as_deref() == Some(session_path)
        }) {
            self.pending_signals.remove(pos);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dbus_session_addresses() {
        assert_eq!(
            parse_bus_addresses("unix:path=/run/user/1000/bus"),
            vec![BusAddress::UnixPath("/run/user/1000/bus".into())]
        );
        assert_eq!(
            parse_bus_addresses("unix:path=/tmp/my%20bus,guid=1234;unix:abstract=/tmp/dbus-AbCd"),
            vec![
                BusAddress::UnixPath("/tmp/my bus".into()),
                BusAddress::UnixAbstract("/tmp/dbus-AbCd".into()),
            ]
        );
        assert_eq!(
            parse_bus_addresses("tcp:host=127.0.0.1,port=1234;unix:abstract=/tmp/dbus-x"),
            vec![BusAddress::UnixAbstract("/tmp/dbus-x".into())]
        );
        assert!(parse_bus_addresses("nonce-tcp:host=localhost").is_empty());
        assert_eq!(sender_token_from_unique_name(":1.42"), "1_42");
        assert_eq!(sender_token_from_unique_name(":1.1234"), "1_1234");
        assert_eq!(sender_token_from_unique_name(":1.2.3"), "1_2_3");
    }

    #[test]
    fn round_trips_portal_messages_and_empty_dict_alignment() {
        // Test NotifyPointerButton(o session_handle, a{sv} {}, i 272, u 1)
        // which exercises the critical empty-array 8-byte alignment rule!
        let args = vec![
            DbusValue::ObjectPath("/org/freedesktop/portal/desktop/session/1_42/tok".into()),
            DbusValue::dict_sv(vec![]),
            DbusValue::Int32(272),
            DbusValue::Uint32(1),
        ];
        let encoded = encode_message(
            MSG_METHOD_CALL,
            7,
            Some("org.freedesktop.portal.Desktop"),
            Some("/org/freedesktop/portal/desktop"),
            Some("org.freedesktop.portal.RemoteDesktop"),
            Some("NotifyPointerButton"),
            &args,
        )
        .unwrap();
        let decoded = decode_message(&encoded).unwrap();
        assert_eq!(decoded.msg_type, MSG_METHOD_CALL);
        assert_eq!(decoded.serial, 7);
        assert_eq!(
            decoded.destination.as_deref(),
            Some("org.freedesktop.portal.Desktop")
        );
        assert_eq!(
            decoded.path.as_deref(),
            Some("/org/freedesktop/portal/desktop")
        );
        assert_eq!(
            decoded.interface.as_deref(),
            Some("org.freedesktop.portal.RemoteDesktop")
        );
        assert_eq!(decoded.member.as_deref(), Some("NotifyPointerButton"));
        assert_eq!(decoded.sender, None);
        assert_eq!(decoded.body, args);
    }

    #[test]
    fn round_trips_complex_portal_response_with_streams_and_all_scalars() {
        let stream_entry = DbusValue::Struct(vec![
            DbusValue::Uint32(55),
            DbusValue::dict_sv(vec![
                (
                    "size",
                    DbusValue::Struct(vec![DbusValue::Int32(1280), DbusValue::Int32(800)]),
                ),
                ("source_type", DbusValue::Uint32(1)),
            ]),
        ]);
        let results = DbusValue::dict_sv(vec![
            ("uri", DbusValue::String("file:///tmp/shot%201.png".into())),
            ("devices", DbusValue::Uint32(3)),
            ("ok", DbusValue::Bool(true)),
            ("scale", DbusValue::Double(1.5)),
            ("i16", DbusValue::Int16(-12)),
            ("u16", DbusValue::Uint16(512)),
            ("i64", DbusValue::Int64(-99_000_000_000)),
            ("u64", DbusValue::Uint64(99_000_000_000)),
            ("byte", DbusValue::Byte(0xab)),
            (
                "streams",
                DbusValue::Array("(ua{sv})".into(), vec![stream_entry]),
            ),
        ]);
        let args = vec![DbusValue::Uint32(0), results];
        let encoded = encode_message(
            MSG_SIGNAL,
            99,
            None,
            Some("/org/freedesktop/portal/desktop/request/1_42/tok"),
            Some("org.freedesktop.portal.Request"),
            Some("Response"),
            &args,
        )
        .unwrap();
        let decoded = decode_message(&encoded).unwrap();
        assert_eq!(decoded.msg_type, MSG_SIGNAL);
        assert_eq!(decoded.body[0].as_u32(), Some(0));
        let map = decoded.body[1].as_dict_sv().unwrap();
        assert_eq!(map["uri"].as_str(), Some("file:///tmp/shot%201.png"));
        assert_eq!(map["devices"].as_u32(), Some(3));
        assert_eq!(map["ok"], DbusValue::Bool(true));
        assert_eq!(map["scale"], DbusValue::Double(1.5));
        assert_eq!(map["i16"], DbusValue::Int16(-12));
        assert_eq!(map["u16"], DbusValue::Uint16(512));
        assert_eq!(map["i64"], DbusValue::Int64(-99_000_000_000));
        assert_eq!(map["u64"], DbusValue::Uint64(99_000_000_000));
        assert_eq!(map["byte"], DbusValue::Byte(0xab));
        assert_eq!(map["i64"].as_i32(), None);
        assert_eq!(DbusValue::Int32(-7).as_i32(), Some(-7));
    }

    #[test]
    fn decodes_big_endian_dbus_error_message() {
        // Construct a minimal big-endian ERROR message with REPLY_SERIAL=3,
        // ERROR_NAME="org.example.Err", SIGNATURE="s", body="boom".
        let mut msg = Vec::new();
        msg.push(b'B');
        msg.push(MSG_ERROR);
        msg.push(0);
        msg.push(1);
        // body: u32 len=4 + "boom" + NUL = 9 bytes
        msg.extend_from_slice(&9u32.to_be_bytes());
        msg.extend_from_slice(&42u32.to_be_bytes()); // serial

        let mut fields = Vec::new();
        // Field 4 (ERROR_NAME): byte 4, sig "s", align 4, string "org.example.Err"
        fields.push(HDR_ERROR_NAME);
        fields.extend_from_slice(&[1, b's', 0]);
        fields.extend_from_slice(&15u32.to_be_bytes());
        fields.extend_from_slice(b"org.example.Err\0");
        while fields.len() % 8 != 0 {
            fields.push(0);
        }
        // Field 5 (REPLY_SERIAL): byte 5, sig "u", align 4, u32 3
        fields.push(HDR_REPLY_SERIAL);
        fields.extend_from_slice(&[1, b'u', 0]);
        fields.extend_from_slice(&3u32.to_be_bytes());
        while fields.len() % 8 != 0 {
            fields.push(0);
        }
        // Field 8 (SIGNATURE): byte 8, sig "g", len 1, "s", NUL
        fields.push(HDR_SIGNATURE);
        fields.extend_from_slice(&[1, b'g', 0]);
        fields.extend_from_slice(&[1, b's', 0]);

        msg.extend_from_slice(&(fields.len() as u32).to_be_bytes());
        msg.extend_from_slice(&fields);
        while msg.len() % 8 != 0 {
            msg.push(0);
        }
        msg.extend_from_slice(&4u32.to_be_bytes());
        msg.extend_from_slice(b"boom\0");

        let decoded = decode_message(&msg).unwrap();
        assert_eq!(decoded.msg_type, MSG_ERROR);
        assert_eq!(decoded.serial, 42);
        assert_eq!(decoded.reply_serial, Some(3));
        assert_eq!(decoded.error_name.as_deref(), Some("org.example.Err"));
        assert_eq!(decoded.body[0].as_str(), Some("boom"));

        let ret = encode_message(
            MSG_METHOD_RETURN,
            43,
            None,
            None,
            None,
            None,
            &[DbusValue::ObjectPath("/org/freedesktop/portal/desktop/request/1_1/t".into())],
        )
        .unwrap();
        let ret_dec = decode_message(&ret).unwrap();
        assert_eq!(ret_dec.msg_type, MSG_METHOD_RETURN);
        assert_eq!(
            ret_dec.body[0].as_str(),
            Some("/org/freedesktop/portal/desktop/request/1_1/t")
        );
    }
}
