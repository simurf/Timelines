//! Decodes the audio of a [`MediaFile`](crate::session::MediaFile) into floating point samples:
//! AIFF and AIFC (big and little endian PCM, float), WAV (PCM, float, extensible) and raw PCM.

use std::path::PathBuf;

use crate::model::{AudioContainer, Essence};
use crate::session::MediaFile;
use crate::Error;

/// Decoded audio: one sample vector per channel.
#[derive(Debug, Clone, Default)]
pub struct Pcm {
    pub rate: f64,
    pub channels: Vec<Vec<f32>>,
}

impl Pcm {
    pub fn frames(&self) -> usize {
        self.channels.first().map(Vec::len).unwrap_or(0)
    }
}

/// Where the bytes of a media file come from.
pub fn essence_bytes(e: &Essence) -> Result<Vec<u8>, Error> {
    match e {
        Essence::Embedded { omf, value } => {
            let mut out = Vec::with_capacity(value.len() as usize);
            crate::bento::copy_value(omf, value, &mut out)?;
            Ok(out)
        }
        Essence::Memory { data } => Ok(data.as_ref().clone()),
        Essence::AafStream { file, stream } => crate::aaf_read::AafFile::read_stream(file, stream),
        Essence::External { url } => {
            let p: PathBuf = crate::omf::url_to_path(url).unwrap_or_else(|| PathBuf::from(url));
            Ok(std::fs::read(p)?)
        }
        Essence::Missing => Err(Error::Unsupported("audio file is offline".into())),
    }
}

pub fn load(f: &MediaFile) -> Result<Pcm, Error> {
    let bytes = essence_bytes(&f.essence)?;
    decode(&bytes, f)
}

pub fn decode(b: &[u8], hint: &MediaFile) -> Result<Pcm, Error> {
    if b.len() >= 12 && &b[..4] == b"FORM" && (&b[8..12] == b"AIFF" || &b[8..12] == b"AIFC") {
        return aiff(b);
    }
    if b.len() >= 12 && (&b[..4] == b"RIFF" || &b[..4] == b"RF64") && &b[8..12] == b"WAVE" {
        return wave(b);
    }
    if hint.container == AudioContainer::Pcm || hint.container == AudioContainer::Wave {
        let bits = if hint.bits == 0 { 16 } else { hint.bits };
        return Ok(Pcm { rate: hint.rate, channels: ints(b, hint.channels.max(1) as usize, bits, false, false) });
    }
    Err(Error::Unsupported("unknown audio format".into()))
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn ext80(b: &[u8]) -> f64 {
    let exp = (((b[0] & 0x7f) as i32) << 8) | b[1] as i32;
    let mant = u64::from_be_bytes(b[2..10].try_into().unwrap());
    if exp == 0 && mant == 0 {
        return 0.0;
    }
    mant as f64 * 2f64.powi(exp - 16383 - 63)
}

/// Integer PCM to float, interleaved input.
fn ints(d: &[u8], ch: usize, bits: u16, be: bool, unsigned8: bool) -> Vec<Vec<f32>> {
    let bps = (bits as usize).div_ceil(8).max(1);
    let frames = d.len() / (bps * ch);
    let mut out = vec![Vec::with_capacity(frames); ch];
    let scale = 1.0 / (1u64 << (bps * 8 - 1)) as f32;
    for f in 0..frames {
        for (c, o) in out.iter_mut().enumerate() {
            let s = &d[(f * ch + c) * bps..][..bps];
            let v: i32 = match (bps, be) {
                (1, _) => {
                    if unsigned8 {
                        s[0] as i32 - 128
                    } else {
                        s[0] as i8 as i32
                    }
                }
                (2, false) => i16::from_le_bytes([s[0], s[1]]) as i32,
                (2, true) => i16::from_be_bytes([s[0], s[1]]) as i32,
                (3, false) => (i32::from_le_bytes([0, s[0], s[1], s[2]])) >> 8,
                (3, true) => (i32::from_be_bytes([s[0], s[1], s[2], 0])) >> 8,
                (_, false) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                (_, true) => i32::from_be_bytes([s[0], s[1], s[2], s[3]]),
            };
            o.push(v as f32 * scale);
        }
    }
    out
}

fn floats(d: &[u8], ch: usize, bits: u16, be: bool) -> Vec<Vec<f32>> {
    let bps = if bits == 64 { 8 } else { 4 };
    let frames = d.len() / (bps * ch);
    let mut out = vec![Vec::with_capacity(frames); ch];
    for f in 0..frames {
        for (c, o) in out.iter_mut().enumerate() {
            let s = &d[(f * ch + c) * bps..][..bps];
            let v = match (bps, be) {
                (8, false) => f64::from_le_bytes(s.try_into().unwrap()) as f32,
                (8, true) => f64::from_be_bytes(s.try_into().unwrap()) as f32,
                (_, false) => f32::from_le_bytes(s.try_into().unwrap()),
                (_, true) => f32::from_be_bytes(s.try_into().unwrap()),
            };
            o.push(v);
        }
    }
    out
}

fn aiff(b: &[u8]) -> Result<Pcm, Error> {
    let is_aifc = &b[8..12] == b"AIFC";
    let mut i = 12;
    let (mut ch, mut bits, mut rate, mut comp) = (0usize, 16u16, 0.0, *b"NONE");
    let mut data: Option<&[u8]> = None;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let sz = be32(&b[i + 4..]) as usize;
        let body = &b[i + 8..(i + 8 + sz).min(b.len())];
        if id == b"COMM" && body.len() >= 18 {
            ch = be16(body) as usize;
            bits = be16(&body[6..]);
            rate = ext80(&body[8..18]);
            if is_aifc && body.len() >= 22 {
                comp.copy_from_slice(&body[18..22]);
            }
        } else if id == b"SSND" && body.len() >= 8 {
            let off = be32(body) as usize;
            data = Some(&body[(8 + off).min(body.len())..]);
        }
        i += 8 + sz + (sz & 1);
    }
    let d = data.ok_or_else(|| Error::Corrupt("AIFF has no sound data".into()))?;
    if ch == 0 {
        return Err(Error::Corrupt("AIFF has no format chunk".into()));
    }
    let channels = match &comp {
        b"NONE" | b"twos" => ints(d, ch, bits, true, false),
        b"sowt" => ints(d, ch, bits, false, false),
        b"in24" => ints(d, ch, 24, true, false),
        b"in32" => ints(d, ch, 32, true, false),
        b"raw " => ints(d, ch, 8, true, true),
        b"fl32" | b"FL32" => floats(d, ch, 32, true),
        b"fl64" | b"FL64" => floats(d, ch, 64, true),
        other => {
            return Err(Error::Unsupported(format!(
                "compressed AIFC audio ({}) is not supported",
                String::from_utf8_lossy(other)
            )))
        }
    };
    Ok(Pcm { rate, channels })
}

fn wave(b: &[u8]) -> Result<Pcm, Error> {
    let mut i = 12;
    let mut fmt: Option<(u16, usize, f64, u16)> = None;
    let mut data: Option<&[u8]> = None;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let mut sz = le32(&b[i + 4..]) as usize;
        if id == b"data" && (sz == 0xFFFF_FFFF || i + 8 + sz > b.len()) {
            sz = b.len() - i - 8; // RF64 or a truncated length: take the rest
        }
        let body = &b[i + 8..(i + 8 + sz).min(b.len())];
        if id == b"fmt " && body.len() >= 16 {
            let mut tag = le16(body);
            if tag == 0xFFFE && body.len() >= 26 {
                tag = le16(&body[24..]);
            }
            fmt = Some((tag, le16(&body[2..]) as usize, le32(&body[4..]) as f64, le16(&body[14..])));
        } else if id == b"data" {
            data = Some(body);
        }
        i += 8 + sz + (sz & 1);
    }
    let (tag, ch, rate, bits) = fmt.ok_or_else(|| Error::Corrupt("WAV has no format chunk".into()))?;
    let d = data.ok_or_else(|| Error::Corrupt("WAV has no data chunk".into()))?;
    let ch = ch.max(1);
    let channels = match tag {
        1 => ints(d, ch, bits, false, bits <= 8),
        3 => floats(d, ch, bits, false),
        t => return Err(Error::Unsupported(format!("compressed WAV audio (format {t}) is not supported"))),
    };
    Ok(Pcm { rate, channels })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_formats() {
        let d = [0x00, 0x00, 0x40, 0xff, 0xff, 0x7f]; // two 24-bit LE samples
        let v = ints(&d, 1, 24, false, false);
        assert_eq!(v[0].len(), 2);
        assert!((v[0][0] - 0.5).abs() < 1e-6);
        assert!((v[0][1] - 1.0).abs() < 1e-5);
        let be = [0x40, 0x00, 0x00, 0x00];
        let v = ints(&be, 2, 16, true, false);
        assert!((v[0][0] - 0.5).abs() < 1e-6 && v[1][0] == 0.0);
    }
}
