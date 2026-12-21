//! Works around a structured-storage fault seen in AAFs from some exporters, so that files
//! Nuendo and other DAWs open still open here.
//!
//! The fault: the last DIFAT sector (the list of FAT sectors that doesn't fit in the header)
//! is padded with zeros instead of FREESECT, and its "next DIFAT sector" link points one past
//! the end of the file instead of ENDOFCHAIN. The `cfb` crate follows that link and refuses
//! the file ("DIFAT chain includes sector index N, but sector count is only N").
//!
//! The repair only touches DIFAT sectors, and only when the header's FAT and DIFAT counts agree
//! with each other, so it never guesses: the header says how many DIFAT sectors there are and
//! how many FAT sectors they list, and anything past that is end-of-list padding. A valid file
//! needs no patches and is read exactly as before.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

const FREESECT: u32 = 0xFFFF_FFFF;
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const MAX_REGULAR: u32 = 0xFFFF_FFFA;
const HEADER_DIFAT: u64 = 109;
const MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// A 4-byte value to write over the file at an offset.
pub type Patch = (u64, u32);

/// Works out the patches a file needs (none for a valid file).
pub fn find_patches<R: Read + Seek>(r: &mut R) -> io::Result<Vec<Patch>> {
    let len = r.seek(SeekFrom::End(0))?;
    if len < 512 {
        return Ok(Vec::new());
    }
    let mut h = [0u8; 512];
    r.seek(SeekFrom::Start(0))?;
    r.read_exact(&mut h)?;
    if h[..8] != MAGIC {
        return Ok(Vec::new());
    }
    let u16_at = |o: usize| u16::from_le_bytes([h[o], h[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
    let sector_len: u64 = match u16_at(30) {
        9 => 512,
        12 => 4096,
        _ => return Ok(Vec::new()),
    };
    if len < sector_len {
        return Ok(Vec::new());
    }
    let num_sectors = len.div_ceil(sector_len) - 1;
    let num_fat = u32_at(44) as u64;
    let first_difat = u32_at(68);
    let num_difat = u32_at(72) as u64;
    let per = sector_len / 4 - 1;
    // Only repair when the header's counts are consistent with each other.
    if num_difat == 0
        || num_fat <= HEADER_DIFAT
        || num_fat > HEADER_DIFAT + num_difat * per
        || num_fat <= HEADER_DIFAT + (num_difat - 1) * per
    {
        return Ok(Vec::new());
    }
    let mut patches = Vec::new();
    let mut cur = first_difat;
    let mut buf = vec![0u8; sector_len as usize];
    for k in 0..num_difat {
        if cur > MAX_REGULAR || cur as u64 >= num_sectors {
            // The chain breaks before the header says it ends: not the fault this fixes.
            return Ok(Vec::new());
        }
        let base = (cur as u64 + 1) * sector_len;
        r.seek(SeekFrom::Start(base))?;
        r.read_exact(&mut buf)?;
        let entry = |j: u64| {
            let o = (j * 4) as usize;
            u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]])
        };
        for j in 0..per {
            let idx = HEADER_DIFAT + k * per + j;
            if idx >= num_fat && entry(j) != FREESECT {
                patches.push((base + j * 4, FREESECT));
            }
        }
        let next = entry(per);
        if k == num_difat - 1 {
            if next != ENDOFCHAIN && next != FREESECT {
                patches.push((base + per * 4, ENDOFCHAIN));
            }
        } else {
            cur = next;
        }
    }
    Ok(patches)
}

/// A reader that shows a file with patches laid over it, without changing the file.
pub struct Patched<R> {
    inner: R,
    pos: u64,
    patches: Vec<(u64, [u8; 4])>,
}

impl<R: Read + Seek> Patched<R> {
    pub fn new(mut inner: R, patches: &[Patch]) -> io::Result<Patched<R>> {
        let pos = inner.stream_position()?;
        let patches = patches.iter().map(|&(o, v)| (o, v.to_le_bytes())).collect();
        Ok(Patched { inner, pos, patches })
    }
}

impl<R: Read + Seek> Read for Patched<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(out)?;
        let start = self.pos;
        let end = start + n as u64;
        for (o, bytes) in &self.patches {
            for (i, b) in bytes.iter().enumerate() {
                let at = o + i as u64;
                if at >= start && at < end {
                    out[(at - start) as usize] = *b;
                }
            }
        }
        self.pos = end;
        Ok(n)
    }
}

impl<R: Read + Seek> Seek for Patched<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = self.inner.seek(to)?;
        Ok(self.pos)
    }
}

pub type Reader = Patched<BufReader<File>>;

/// Opens a structured storage file for reading, repairing the DIFAT fault in memory.
/// Returns the compound file and whether a repair was needed.
pub fn open_read(path: &Path) -> io::Result<(cfb::CompoundFile<Reader>, bool)> {
    let mut f = BufReader::new(File::open(path)?);
    let patches = find_patches(&mut f)?;
    f.seek(SeekFrom::Start(0))?;
    let cf = cfb::CompoundFile::open(Patched::new(f, &patches)?)?;
    Ok((cf, !patches.is_empty()))
}

/// Repairs the DIFAT fault in a file in place (used on the copy that Prepare file edits).
/// Returns whether anything was changed.
pub fn repair_in_place(path: &Path) -> io::Result<bool> {
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let patches = find_patches(&mut f)?;
    for &(o, v) in &patches {
        f.seek(SeekFrom::Start(o))?;
        f.write_all(&v.to_le_bytes())?;
    }
    f.flush()?;
    Ok(!patches.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Builds a valid file with more than 109 FAT sectors (so it has a DIFAT sector), then
    /// breaks its DIFAT the way the faulty exporter does.
    fn big_file() -> Vec<u8> {
        let mut cf = cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new())).unwrap();
        // 110 FAT sectors * 128 entries * 512 bytes needs about 7.2 MB of data.
        let data = vec![7u8; 7_400_000];
        cf.create_stream("/big").unwrap().write_all(&data).unwrap();
        cf.flush().unwrap();
        cf.into_inner().into_inner()
    }

    fn break_difat(d: &mut [u8]) {
        let u32_at = |d: &[u8], o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        let num_fat = u32_at(d, 44) as usize;
        let first = u32_at(d, 68) as usize;
        let num_sectors = d.len() / 512 - 1;
        let base = (first + 1) * 512;
        for j in (num_fat - 109)..127 {
            d[base + j * 4..base + j * 4 + 4].copy_from_slice(&0u32.to_le_bytes());
        }
        d[base + 508..base + 512].copy_from_slice(&(num_sectors as u32).to_le_bytes());
    }

    #[test]
    fn valid_file_needs_no_patches() {
        let d = big_file();
        assert!(u32::from_le_bytes(d[72..76].try_into().unwrap()) >= 1, "test file should have a DIFAT sector");
        assert!(find_patches(&mut Cursor::new(d)).unwrap().is_empty());
    }

    #[test]
    fn broken_difat_is_repaired() {
        let mut d = big_file();
        break_difat(&mut d);
        assert!(cfb::CompoundFile::open(Cursor::new(d.clone())).is_err());
        let patches = find_patches(&mut Cursor::new(&d)).unwrap();
        assert!(!patches.is_empty());
        let mut cf = cfb::CompoundFile::open(Patched::new(Cursor::new(d), &patches).unwrap()).unwrap();
        let mut back = Vec::new();
        cf.open_stream("/big").unwrap().read_to_end(&mut back).unwrap();
        assert_eq!(back.len(), 7_400_000);
        assert!(back.iter().all(|&b| b == 7));
    }
}
