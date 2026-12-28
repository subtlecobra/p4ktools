//! Read-only P4K (CIG zip64 variant) index and entry reader.
//!
//! Handles the zip64 end-of-central-directory, store (0), deflate (8) and CIG's zstd (100) methods.  The whole central directory is
//! indexed once (about 1.4 million entries; the central directory is memory mapped and its records are parsed in parallel) so
//! entries can be found by name and read on demand.  A few small script/XML files (4,276, flagged in the central directory's extra
//! block) are stored encrypted: they are decrypted with the key found in the game executable (see crypto.rs); without the
//! executable they fail with `Error::Unreadable`.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rayon::prelude::*;

use crate::crypto;

/// File names by lower-case base name, for one directory index.
type ByBase = HashMap<String, Vec<String>>;
/// The entries of the archive and the entry of each path.
type Index = (Vec<Entry>, HashMap<Arc<str>, usize>);

const EOCD: &[u8] = b"PK\x05\x06";
const LOC64: &[u8] = b"PK\x06\x07";
const CDFH: &[u8] = b"PK\x01\x02";
const LFH: &[u8] = b"PK\x03\x04";
const ZSTD_MAGIC: &[u8] = b"\x28\xb5\x2f\xfd";

/// Not a zip flag: set from the extra block (crypto.rs); zip bit 0 is 0 for every entry of the archive.
pub const ENCRYPTED: u32 = 0x10000;

#[derive(Debug)]
pub enum Error {
    /// Entry payload is not a plain stored / deflate / zstd stream (e.g. stored in the archive's encrypted form, or the key
    /// is not available).
    Unreadable(String),
    /// Any other malformed entry or I/O failure.
    Bad(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unreadable(s) | Error::Bad(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: Arc<str>,
    pub method: u16,
    pub flags: u32,
    pub comp_size: u64,
    pub size: u64,
    pub offset: u64,
}

impl Entry {
    pub fn encrypted(&self) -> bool {
        self.flags & (1 | ENCRYPTED) != 0
    }
}

/// Lowercase with an ASCII fast path (the archive's names are ASCII).
pub fn lower(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_lowercase()
    } else {
        s.to_lowercase()
    }
}

fn ends_with_ci(name: &str, ext: &str) -> bool {
    let (n, e) = (name.as_bytes(), ext.as_bytes());
    if e.is_ascii() {
        n.len() >= e.len() && n[n.len() - e.len()..].eq_ignore_ascii_case(e)
    } else {
        lower(name).ends_with(ext)
    }
}

/// The extension of an entry name as `lower_index` groups it: from the last '.' of the file name to the end, ASCII letters lowered
/// (other bytes as they are); None for a name without one.  A name ends (ASCII case-insensitively) with a `simple_ext` extension
/// exactly when this is that extension.
fn name_ext(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let dot = b
        .iter()
        .rposition(|&c| c == b'.' || c == b'/')
        .filter(|&i| b[i] == b'.')?;
    // from an ASCII '.' to the end: a char boundary, so the slice is valid UTF-8 and so is its ASCII-lowered copy
    Some(name[dot..].to_ascii_lowercase())
}

/// Whether `ext` is an extension `name_ext` can produce: a leading '.', no other '.', no '/', ASCII without capitals.
fn simple_ext(ext: &str) -> bool {
    let b = ext.as_bytes();
    b.len() >= 2
        && b[0] == b'.'
        && b[1..]
            .iter()
            .all(|&c| c != b'.' && c != b'/' && c.is_ascii() && !c.is_ascii_uppercase())
}

/// `{lowercase path: entry index}` for the entries ending with one extension, plus the lowercase paths in archive order.
pub struct LowerIndex {
    pub map: HashMap<Arc<str>, usize>,
    /// Lowercase paths in the order of first appearance (insertion order), each the same string as its key in `map`.
    pub order: Vec<Arc<str>>,
}

pub struct P4k {
    pub path: PathBuf,
    mmap: memmap2::Mmap,
    /// Entries in archive order (a repeated name keeps its first position and its last record).
    pub entries: Vec<Entry>,
    by_name: HashMap<Arc<str>, usize>,
    /// One cell per extension: the first thread to ask builds the index, the others wait for it (see `lower_index`).
    lower: Mutex<HashMap<String, Arc<OnceLock<Arc<LowerIndex>>>>>,
    /// `{name_ext: entry indexes in archive order}`, so that an index is built from the entries of its extension, not from a scan.
    by_ext: HashMap<String, Vec<u32>>,
    by_base: Mutex<HashMap<String, Arc<ByBase>>>,
    /// Of an archive opened with [`P4k::open_named`], in place of everything above.
    named: Option<Named>,
    key_candidates: OnceLock<std::result::Result<Vec<[u8; 16]>, String>>,
    key: OnceLock<[u8; 16]>,
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub(crate) fn parse_record(cd: &[u8], pos: usize) -> Entry {
    let flags_zip = u16_at(cd, pos + 8) as u32;
    let method = u16_at(cd, pos + 10);
    let mut comp = u32_at(cd, pos + 20) as u64;
    let mut size = u32_at(cd, pos + 24) as u64;
    let nlen = u16_at(cd, pos + 28) as usize;
    let elen = u16_at(cd, pos + 30) as usize;
    let mut off = u32_at(cd, pos + 42) as u64;
    let name = String::from_utf8_lossy(&cd[pos + 46..pos + 46 + nlen]).replace('\\', "/");
    let extra = &cd[pos + 46 + nlen..pos + 46 + nlen + elen];
    let mut flags = flags_zip;
    const SAT: u64 = 0xFFFF_FFFF;
    if comp == SAT || size == SAT || off == SAT {
        let mut ep = 0;
        while ep + 4 <= extra.len() {
            let tag = u16_at(extra, ep);
            let tlen = u16_at(extra, ep + 2) as usize;
            if tag == 1 {
                // zip64 extended information, fields present only for the saturated values
                let mut vo = ep + 4;
                if size == SAT && vo + 8 <= extra.len() {
                    size = u64_at(extra, vo);
                    vo += 8;
                }
                if comp == SAT && vo + 8 <= extra.len() {
                    comp = u64_at(extra, vo);
                    vo += 8;
                }
                if off == SAT && vo + 8 <= extra.len() {
                    off = u64_at(extra, vo);
                }
            }
            ep += 4 + tlen;
        }
    }
    if extra.len() == crypto::EXTRA_LEN && u16_at(extra, crypto::FLAG_OFFSET) == 1 {
        flags |= ENCRYPTED;
    }
    Entry {
        name: Arc::from(name),
        method,
        flags,
        comp_size: comp,
        size,
        offset: off,
    }
}

/// The central directory of the archive `m`, and where it starts.
pub(crate) fn central_directory(m: &[u8]) -> Result<(usize, &[u8])> {
    let bad = |s: &str| Error::Bad(s.to_string());
    let end = m.len();
    let start = end.saturating_sub(128 * 1024);
    let tail = &m[start..end];
    let rel = tail
        .windows(4)
        .rposition(|w| w == EOCD)
        .ok_or_else(|| bad("no end of central directory"))?;
    let eocd = start + rel;
    if eocd + 22 > end {
        return Err(bad("truncated end of central directory"));
    }
    let mut cd_size = u32_at(m, eocd + 12) as u64;
    let mut cd_off = u32_at(m, eocd + 16) as u64;
    if eocd >= 20 && &m[eocd - 20..eocd - 16] == LOC64 {
        let eocd64_off = u64_at(m, eocd - 20 + 8) as usize;
        if eocd64_off + 56 > end {
            return Err(bad("bad zip64 end of central directory"));
        }
        cd_size = u64_at(m, eocd64_off + 40);
        cd_off = u64_at(m, eocd64_off + 48);
    }
    let cd_end = (cd_off + cd_size).min(end as u64) as usize;
    let from = (cd_off as usize).min(end);
    Ok((from, &m[from..cd_end]))
}

/// Where the record of each name is, by a hash of the name, and the entries asked for so far.
struct Named {
    /// Six bytes an entry: where each run of equal upper hash halves begins in the two lists below, sorted by hash,
    /// then offset. The lists are the lower hash half and the offset of the record in the central directory.
    starts: Vec<u32>,
    lows: Vec<u16>,
    offsets: Vec<u32>,
    /// by that offset
    found: Mutex<HashMap<u32, Box<Entry>>>,
}

impl Named {
    fn new(m: &[u8]) -> Result<Named> {
        let (start, cd) = central_directory(m)?;
        let mut index = Vec::with_capacity(1 << 21);
        let mut released = 0usize;
        for at in records(cd) {
            let Some(name) = record_name(cd, at) else {
                continue;
            };
            let at32 = u32::try_from(at)
                .map_err(|_| Error::Bad("central directory too large".to_string()))?;
            index.push((name_hash(name), at32));
            if at - released >= RELEASE_STEP {
                release(m, start + released, at - released);
                released = at;
            }
        }
        release(m, start + released, cd.len() - released);
        index.sort_unstable();
        let mut starts = vec![0u32; (1 << 16) + 1];
        for (h, _) in &index {
            starts[(h >> 16) as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        Ok(Named {
            starts,
            lows: index.iter().map(|(h, _)| *h as u16).collect(),
            offsets: index.iter().map(|(_, at)| *at).collect(),
            found: Mutex::default(),
        })
    }

    /// The records whose name has the hash `key`, in the order of the directory.
    fn records_of(&self, key: u32) -> &[u32] {
        let high = (key >> 16) as usize;
        let (from, to) = (self.starts[high] as usize, self.starts[high + 1] as usize);
        let lows = &self.lows[from..to];
        let low = key as u16;
        let first = from + lows.partition_point(|l| *l < low);
        let end = from + lows.partition_point(|l| *l <= low);
        &self.offsets[first..end]
    }
}

/// A hash of a name that does not tell case or the two slashes apart (FNV-1a).
fn name_hash(name: &[u8]) -> u32 {
    name.iter().fold(0x811c_9dc5, |h, &b| {
        let b = if b == b'\\' {
            b'/'
        } else {
            b.to_ascii_lowercase()
        };
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Mapped pages gone through are given back in steps of this.
pub(crate) const RELEASE_STEP: usize = 4 << 20;

const FAULT_AROUND: usize = 64 << 10;

/// Give mapped pages back: they are read from the file again if they are needed again.
pub(crate) fn release(m: &[u8], at: usize, len: usize) {
    if len == 0 {
        return;
    }
    // the system maps the pages round the one that is touched too: take those back with it
    let end = at
        .saturating_add(len)
        .saturating_add(FAULT_AROUND)
        .min(m.len());
    let Some(bytes) = m.get(at.saturating_sub(FAULT_AROUND)..end) else {
        return;
    };
    if bytes.is_empty() {
        return;
    }
    // from the start of the first page: both systems want whole pages
    let extra = bytes.as_ptr() as usize % 4096;
    let (from, len) = (bytes.as_ptr().wrapping_sub(extra), bytes.len() + extra);
    #[cfg(unix)]
    {
        extern "C" {
            fn madvise(addr: *const u8, len: usize, advice: i32) -> i32;
        }
        const DONT_NEED: i32 = 4;
        // SAFETY: inside a read-only mapping of a file (which starts on a page), so a page given back reads as before.
        unsafe { madvise(from, len, DONT_NEED) };
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn VirtualUnlock(addr: *const u8, len: usize) -> i32;
        }
        // SAFETY: of pages that are not locked this changes nothing but takes them out of the working set.
        unsafe { VirtualUnlock(from, len) };
    }
}

/// Maps the archive for reading.
pub(crate) fn map(path: &Path) -> Result<memmap2::Mmap> {
    let bad = |e: std::io::Error| Error::Bad(format!("{}: {}", path.display(), e));
    let f = std::fs::File::open(path).map_err(bad)?;
    // SAFETY: the game's archive is not written while tools read it.
    unsafe { memmap2::Mmap::map(&f) }.map_err(bad)
}

/// Where each record of the central directory `cd` begins, in order.
pub(crate) fn records(cd: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        if at + 46 > cd.len() || &cd[at..at + 4] != CDFH {
            return None;
        }
        let here = at;
        at += 46
            + u16_at(cd, here + 28) as usize
            + u16_at(cd, here + 30) as usize
            + u16_at(cd, here + 32) as usize;
        Some(here)
    })
}

/// The name of the record at `at`, as stored; `None` when the record runs past the directory.
pub(crate) fn record_name(cd: &[u8], at: usize) -> Option<&[u8]> {
    let name = at + 46 + u16_at(cd, at + 28) as usize;
    (name + u16_at(cd, at + 30) as usize <= cd.len()).then(|| &cd[at + 46..name])
}

/// Where the bytes of `entry` are in the archive `m`, as stored.
pub(crate) fn data_range(m: &[u8], entry: &Entry) -> Result<std::ops::Range<usize>> {
    let o = entry.offset as usize;
    if o.checked_add(30).is_none_or(|e| e > m.len()) || &m[o..o + 4] != LFH {
        return Err(Error::Bad(format!("bad local header: {}", entry.name)));
    }
    let start = o + 30 + u16_at(m, o + 26) as usize + u16_at(m, o + 28) as usize;
    let end = start.saturating_add(entry.comp_size as usize).min(m.len());
    Ok(start.min(end)..end)
}

/// The contents of `entry` as they are unpacked from `packed`, its stored bytes (decrypted).
pub(crate) fn unpacker<'a>(entry: &Entry, packed: impl Read + 'a) -> Result<Box<dyn Read + 'a>> {
    Ok(match entry.method {
        0 => Box::new(packed),
        8 => Box::new(flate2::read::DeflateDecoder::new(packed)),
        // zero padding may follow the end of the zstd frame
        100 => Box::new(
            zstd::stream::read::Decoder::new(packed)
                .map_err(|e| Error::Bad(format!("zstd {}: {}", entry.name, e)))?
                .single_frame(),
        ),
        m => {
            return Err(Error::Bad(format!(
                "unsupported method {}: {}",
                m, entry.name
            )))
        }
    })
}

impl P4k {
    pub fn open(path: impl AsRef<Path>) -> Result<P4k> {
        let path = path.as_ref().to_path_buf();
        let mmap = map(&path)?;
        let (entries, by_name) =
            crate::timing::timed("archive: central directory", || Self::index(&mmap))?;
        let by_ext = crate::timing::timed("archive: entries by extension", || {
            Self::group_by_ext(&entries)
        });
        Ok(P4k {
            by_ext,
            path,
            mmap,
            entries,
            by_name,
            lower: Mutex::new(HashMap::new()),
            by_base: Mutex::new(HashMap::new()),
            named: None,
            key_candidates: OnceLock::new(),
            key: OnceLock::new(),
        })
    }

    /// Open for looking files up by name only, with a small part of the memory: 8 bytes an entry, and each entry is
    /// parsed when first asked for. [`P4k::get`], [`P4k::find_path`], [`P4k::contains`], [`P4k::raw`] and
    /// [`P4k::read`] work as ever; everything that goes through all entries finds none. The mapped pages read are
    /// given back to the system.
    pub fn open_named(path: impl AsRef<Path>) -> Result<P4k> {
        let path = path.as_ref().to_path_buf();
        let mmap = map(&path)?;
        let named = Named::new(&mmap)?;
        Ok(P4k {
            path,
            mmap,
            entries: Vec::new(),
            by_name: HashMap::new(),
            lower: Mutex::new(HashMap::new()),
            by_ext: HashMap::new(),
            by_base: Mutex::new(HashMap::new()),
            named: Some(named),
            key_candidates: OnceLock::new(),
            key: OnceLock::new(),
        })
    }

    /// The entry of an archive opened by name whose name `is` accepts; `name` in any case leads to it.
    fn lookup(&self, named: &Named, name: &str, is: impl Fn(&str) -> bool) -> Option<&Entry> {
        let (start, cd) = central_directory(&self.mmap).ok()?;
        let key = name_hash(name.as_bytes());
        // the last record of a repeated name wins, as in the index of every entry
        let mut hit = None;
        for &at in named.records_of(key) {
            let raw = record_name(cd, at as usize)?;
            if is(&String::from_utf8_lossy(raw).replace('\\', "/")) {
                hit = Some(at);
            }
            release(&self.mmap, start + at as usize, 46 + raw.len());
        }
        let at = hit?;
        let mut found = named.found.lock().unwrap();
        let entry: *const Entry = &**found.entry(at).or_insert_with(|| {
            let entry = Box::new(parse_record(cd, at as usize));
            release(&self.mmap, start + at as usize, 46 + entry.name.len());
            entry
        });
        // SAFETY: the entry is boxed, never changed and never removed while `self` lives, so it stays where it is
        // after the lock is let go and whatever else is added.
        Some(unsafe { &*entry })
    }

    // ---------------------------------------------------------------- index
    fn index(m: &[u8]) -> Result<Index> {
        let (_, cd) = central_directory(m)?;
        // pass 1: record starts (cheap, sequential); pass 2: parse the records in parallel
        let mut starts = Vec::with_capacity(1 << 21);
        starts.extend(records(cd));
        let parsed: Vec<Entry> = starts
            .par_iter()
            .filter(|&&p| record_name(cd, p).is_some())
            .map(|&p| parse_record(cd, p))
            .collect();
        let mut entries: Vec<Entry> = Vec::with_capacity(parsed.len());
        let mut by_name: HashMap<Arc<str>, usize> = HashMap::with_capacity(parsed.len());
        for e in parsed {
            match by_name.get(&e.name) {
                Some(&i) => entries[i] = e,
                None => {
                    by_name.insert(e.name.clone(), entries.len());
                    entries.push(e);
                }
            }
        }
        Ok((entries, by_name))
    }

    /// The entry indexes of every `name_ext`, each list in archive order (built in parallel at open: ~10 ms for 1.4 M entries).
    fn group_by_ext(entries: &[Entry]) -> HashMap<String, Vec<u32>> {
        let mut groups: HashMap<String, Vec<u32>> = entries
            .par_iter()
            .enumerate()
            .fold(HashMap::new, |mut m: HashMap<String, Vec<u32>>, (i, e)| {
                if let Some(x) = name_ext(&e.name) {
                    match m.get_mut(&x) {
                        Some(v) => v.push(i as u32),
                        None => {
                            m.insert(x, vec![i as u32]);
                        }
                    }
                }
                m
            })
            .reduce(HashMap::new, |mut a, b| {
                for (k, v) in b {
                    a.entry(k).or_default().extend(v);
                }
                a
            });
        // the reduction joins neighbouring pieces in order, but the order of an index is part of what the callers see: make it certain
        groups.values_mut().for_each(|v| v.sort_unstable());
        groups
    }

    // ---------------------------------------------------------------- lookups
    /// Entry by exact (case-sensitive) archive name.
    pub fn get(&self, name: &str) -> Option<&Entry> {
        if let Some(named) = &self.named {
            return self.lookup(named, name, |is| is == name);
        }
        self.by_name.get(name).map(|&i| &self.entries[i])
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Entries whose lowercase path contains `needle` (and ends with one of `suffixes`, lowercase).
    pub fn find<'a>(
        &'a self,
        needle: &str,
        suffixes: &'a [&str],
    ) -> impl Iterator<Item = &'a Entry> + 'a {
        let needle = lower(&needle.replace('\\', "/"));
        self.entries.iter().filter(move |e| {
            let low = lower(&e.name);
            low.contains(&needle)
                && (suffixes.is_empty() || suffixes.iter().any(|s| low.ends_with(s)))
        })
    }

    /// Every entry whose name ends with `ext` (ASCII case ignored), in archive order: from the extension groups for a plain
    /// extension ('.svg'), by a scan of all entries for anything else.  For the callers that used to test every name of the
    /// archive to find the few files of one kind.
    pub fn with_ext<'a>(&'a self, ext: &'a str) -> Box<dyn Iterator<Item = &'a Entry> + 'a> {
        if simple_ext(ext) {
            Box::new(
                self.by_ext
                    .get(ext)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                    .iter()
                    .map(move |&i| &self.entries[i as usize]),
            )
        } else {
            Box::new(
                self.entries
                    .iter()
                    .filter(move |e| ends_with_ci(&e.name, ext)),
            )
        }
    }

    /// Entries ending with `ext` (lowercase), by lowercase path; built once per extension.
    ///
    /// One thread builds an index and the others wait for it.  The build is sequential on purpose: it must not use the rayon pool,
    /// because the threads waiting for it may be all of the pool's workers (a zone compile asks from every worker at once), and a
    /// builder waiting for workers that wait for the builder is a deadlock (seen with concurrent tests when the build ran a
    /// `par_iter` under a lock).  The earlier answer to that was to let every thread build its own copy, which a compile that fans
    /// out multiplied (EMPIRICAL: the `.mtl` index built 30 times in one Idris M compile, 2 s of CPU).  The build is cheap without
    /// the pool since `by_ext` hands it the entries of the extension: only an unusual suffix (several dots, capitals) scans them all.
    pub fn lower_index(&self, ext: &str) -> Arc<LowerIndex> {
        let cell = self
            .lower
            .lock()
            .unwrap()
            .entry(ext.to_string())
            .or_default()
            .clone();
        cell.get_or_init(|| {
            let t0 = std::time::Instant::now();
            let scanned: Vec<u32>;
            let ids: &[u32] = if simple_ext(ext) {
                self.by_ext.get(ext).map(Vec::as_slice).unwrap_or(&[])
            } else {
                scanned = (0..self.entries.len())
                    .filter(|&i| ends_with_ci(&self.entries[i].name, ext))
                    .map(|i| i as u32)
                    .collect();
                &scanned
            };
            let (mut map, mut order) = (
                HashMap::with_capacity(ids.len()),
                Vec::with_capacity(ids.len()),
            );
            for &i in ids {
                let l: Arc<str> = lower(&self.entries[i as usize].name).into();
                if map.insert(l.clone(), i as usize).is_none() {
                    order.push(l);
                }
            }
            let idx = Arc::new(LowerIndex { map, order });
            crate::timing::note(
                &format!("lower_index({}) {} entries", ext, idx.order.len()),
                t0.elapsed().as_secs_f64(),
            );
            idx
        })
        .clone()
    }

    /// `{lowercase file name: [lowercase paths]}` for every entry ending with `ext` (built once per extension).
    pub fn basename_index(&self, ext: &str) -> Arc<HashMap<String, Vec<String>>> {
        if let Some(i) = self.by_base.lock().unwrap().get(ext) {
            return i.clone();
        }
        let li = self.lower_index(ext);
        let mut idx: HashMap<String, Vec<String>> = HashMap::new();
        for path in &li.order {
            idx.entry(path.rsplit('/').next().unwrap().to_string())
                .or_default()
                .push(path.to_string());
        }
        let idx = Arc::new(idx);
        self.by_base
            .lock()
            .unwrap()
            .insert(ext.to_string(), idx.clone());
        idx
    }

    /// Case-insensitive lookup of 'Data/<rel_path>' among entries ending with `ext`.
    ///
    /// `rel_path` may use backslashes and may or may not already start with 'data/'.  Engine assets are the exception: a path that
    /// starts with 'EngineAssets/' or 'Engine/' is looked up under 'Engine/EngineAssets/' ('Engine/...').  EMPIRICAL: 800 texture
    /// slots of the archive's .mtl files name 'EngineAssets/textures/perlinnoise2d.dds', '.../screeninterference/pixel_layout_crt.tif'
    /// and the like (the Carrack holo table's noise map among them), which exist only as 'Engine/EngineAssets/...'; no entry lives
    /// under 'Data/Engine*' (the engine root is an alias of its own, INFERRED from that layout).
    pub fn find_path(&self, rel_path: &str, ext: &str) -> Option<&Entry> {
        let mut rel = lower(rel_path.replace('\\', "/").trim_start_matches('/'));
        if rel.starts_with("engineassets/") {
            rel = format!("engine/{}", rel);
        } else if !(rel.starts_with("data/") || rel.starts_with("engine/")) {
            rel = format!("data/{}", rel);
        }
        if let Some(named) = &self.named {
            return self.lookup(named, &rel, |is| ends_with_ci(is, ext) && lower(is) == rel);
        }
        let li = self.lower_index(ext);
        li.map.get(rel.as_str()).map(|&i| &self.entries[i])
    }

    // ---------------------------------------------------------------- reading
    /// The archive key: the executable's candidates, the one that turns the first block of `raw` (an encrypted zstd entry) into a zstd
    /// frame.  An entry of another method cannot tell, so it gets the first candidate (the key's place in older builds) until a zstd one
    /// has settled the question.
    fn archive_key(&self, entry: &Entry, raw: &[u8]) -> Result<[u8; 16]> {
        let c = self
            .key_candidates
            .get_or_init(|| crypto::find_keys(&crypto::exe_path(&self.path)));
        let fail = |e: &str| Error::Unreadable(format!("encrypted entry {}: {}", entry.name, e));
        let cands = c.as_ref().map_err(|e| fail(e))?;
        if let Some(k) = self.key.get() {
            return Ok(*k);
        }
        if entry.method == 100 {
            let k = crypto::pick_key(cands, raw, ZSTD_MAGIC)
                .ok_or_else(|| fail("no key near the pattern in the executable decrypts it"))?;
            return Ok(*self.key.get_or_init(|| k));
        }
        cands
            .first()
            .copied()
            .ok_or_else(|| fail("no key candidate"))
    }

    /// Give back every mapped page read so far (see [`P4k::open_named`]): they are read from the file again when
    /// needed. For between pieces of work, as [`P4k::raw`] leaves what it hands out mapped.
    pub fn release_pages(&self) {
        release(&self.mmap, 0, self.mmap.len());
    }

    /// The entry's stored bytes (compressed, still encrypted if flagged), straight from the memory map.
    pub fn raw(&self, entry: &Entry) -> Result<&[u8]> {
        Ok(&self.mmap[data_range(&self.mmap, entry)?])
    }

    pub fn read(&self, entry: &Entry) -> Result<Vec<u8>> {
        let out = self.unpack(entry);
        if self.named.is_some() {
            if let Ok(range) = data_range(&self.mmap, entry) {
                release(&self.mmap, range.start, range.len());
            }
        }
        out
    }

    fn unpack(&self, entry: &Entry) -> Result<Vec<u8>> {
        let raw = self.raw(entry)?;
        let dec;
        let data: &[u8] = if entry.encrypted() {
            dec = crypto::decrypt(raw, &self.archive_key(entry, raw)?);
            &dec
        } else {
            raw
        };
        let unpack = || -> Result<Vec<u8>> {
            let mut out = Vec::with_capacity(entry.size as usize);
            unpacker(entry, data)?
                .read_to_end(&mut out)
                .map_err(|e| Error::Bad(format!("unpacking {}: {}", entry.name, e)))?;
            Ok(out)
        };
        match entry.method {
            0 => Ok(data.to_vec()),
            100 if data.len() < 4 || &data[..4] != ZSTD_MAGIC => Err(Error::Unreadable(format!(
                "not a zstd frame (encrypted in the archive): {}",
                entry.name
            ))),
            // in one piece is faster, and only an encrypted entry has bytes after its frame
            100 if !entry.encrypted() => zstd::bulk::decompress(data, (entry.size as usize).max(1))
                .map_err(|e| Error::Bad(format!("zstd {}: {}", entry.name, e))),
            _ => unpack(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_of_a_name() {
        assert_eq!(name_ext("Data/Objects/a.CGF").as_deref(), Some(".cgf"));
        assert_eq!(name_ext("Data/Textures/x.dds.5").as_deref(), Some(".5"));
        assert_eq!(name_ext("Data/dir.v2/readme"), None); // the dot belongs to a folder
        assert_eq!(name_ext("Data/none"), None);
        assert_eq!(name_ext("Data/\u{e9}t\u{e9}.Mtl").as_deref(), Some(".mtl"));
        for (ext, ok) in [
            (".cgf", true),
            (".5", true),
            (".dds.1", false),
            (".CGF", false),
            ("cgf", false),
            (".", false),
            (".a/b", false),
            (".\u{e9}", false),
        ] {
            assert_eq!(simple_ext(ext), ok, "{}", ext);
        }
        // the grouping agrees with the suffix test it replaces
        for name in [
            "Data/a.CGF",
            "Data/x.dds.5",
            "Data/dir.v2/readme",
            "Data/a.cgfm",
            "a.b.Socpak",
        ] {
            for ext in [".cgf", ".5", ".socpak", ".cgfm", ".v2"] {
                assert_eq!(
                    name_ext(name).as_deref() == Some(ext),
                    ends_with_ci(name, ext),
                    "{} {}",
                    name,
                    ext
                );
            }
        }
    }

    /// Real archive (skipped without `$P4K_PATH`): the index built from the extension groups is the one the scan of every entry gives.
    #[test]
    fn lower_index_equals_the_scan() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p) = P4k::open(&path) else { return };
        for ext in [".socpak", ".mtl", ".5", ".chrparams", ".dds.1", ".nothing"] {
            let (mut map, mut order) = (HashMap::new(), vec![]);
            for (i, e) in p.entries.iter().enumerate() {
                if ends_with_ci(&e.name, ext) {
                    let l = lower(&e.name);
                    if map.insert(l.clone(), i).is_none() {
                        order.push(l);
                    }
                }
            }
            let order: Vec<Arc<str>> = order.into_iter().map(Arc::from).collect();
            let map: HashMap<Arc<str>, usize> = map.into_iter().map(|(path, at)| (path.into(), at)).collect();
            let li = p.lower_index(ext);
            assert_eq!(li.order, order, "{}", ext);
            // the entries themselves, case variants of one path included
            let scan: Vec<&str> = p
                .entries
                .iter()
                .filter(|e| ends_with_ci(&e.name, ext))
                .map(|e| e.name.as_ref())
                .collect();
            assert_eq!(
                p.with_ext(ext).map(|e| e.name.as_ref()).collect::<Vec<_>>(),
                scan,
                "{}",
                ext
            );
            assert_eq!(li.map, map, "{}", ext);
            assert!(ext == ".nothing" || !order.is_empty(), "{}", ext);
        }
    }

    /// Real archive and executable (skipped without `$P4K_PATH`): every encrypted entry of a sample reads, and as what its own name says.
    #[test]
    fn encrypted_entries_read() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p) = P4k::open(&path) else { return };
        if !crypto::exe_path(std::path::Path::new(&path)).exists() {
            return;
        }
        let sample: Vec<&Entry> = p
            .entries
            .iter()
            .filter(|e| e.encrypted())
            .step_by(97)
            .collect();
        assert!(!sample.is_empty());
        for e in sample {
            let data = p
                .read(e)
                .unwrap_or_else(|err| panic!("{}: {}", e.name, err));
            assert_eq!(data.len() as u64, e.size, "{}", e.name);
        }
    }
}
