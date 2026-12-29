//! The protobuf wire format for the handful of secrets-engine messages the
//! client exchanges (`resolver.v1`, `health.v1`, `google.protobuf.Timestamp`).
//! Hand-rolled: the messages are small and the crate carries no protobuf
//! dependency. Unknown fields are skipped, as protobuf requires.

use chrono::{DateTime, Utc};

/// A decoded field value.
#[derive(Debug, Clone, PartialEq)]
pub enum Field<'a> {
    Varint(u64),
    Fixed64(u64),
    Bytes(&'a [u8]),
    Fixed32(u32),
}

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A length-delimited field (string, bytes, embedded message).
pub fn put_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    put_varint(out, (u64::from(field) << 3) | 2);
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn varint(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *data.get(*pos).ok_or("truncated varint")?;
        *pos += 1;
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err("varint overflow".into())
}

/// Decodes the top-level fields of a message, in wire order.
pub fn fields(data: &[u8]) -> Result<Vec<(u32, Field<'_>)>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let key = varint(data, &mut pos)?;
        let number = (key >> 3) as u32;
        let field = match key & 7 {
            0 => Field::Varint(varint(data, &mut pos)?),
            1 => {
                let b = data.get(pos..pos + 8).ok_or("truncated fixed64")?;
                pos += 8;
                Field::Fixed64(u64::from_le_bytes(b.try_into().expect("8 bytes")))
            }
            2 => {
                let len = varint(data, &mut pos)? as usize;
                let b = data
                    .get(pos..pos.checked_add(len).ok_or("length overflow")?)
                    .ok_or("truncated length-delimited field")?;
                pos += len;
                Field::Bytes(b)
            }
            5 => {
                let b = data.get(pos..pos + 4).ok_or("truncated fixed32")?;
                pos += 4;
                Field::Fixed32(u32::from_le_bytes(b.try_into().expect("4 bytes")))
            }
            other => return Err(format!("unsupported wire type {other}")),
        };
        out.push((number, field));
    }
    Ok(out)
}

pub fn string(f: &Field<'_>) -> String {
    match f {
        Field::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    }
}

/// `google.protobuf.Timestamp` (seconds = 1, nanos = 2).
pub fn timestamp(f: &Field<'_>) -> Result<Option<DateTime<Utc>>, String> {
    let Field::Bytes(b) = f else {
        return Ok(None);
    };
    let (mut secs, mut nanos) = (0i64, 0u32);
    for (n, v) in fields(b)? {
        match (n, v) {
            (1, Field::Varint(s)) => secs = s as i64,
            (2, Field::Varint(ns)) => nanos = ns as u32,
            _ => {}
        }
    }
    Ok(DateTime::from_timestamp(secs, nanos))
}
