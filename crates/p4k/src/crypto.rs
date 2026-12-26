//! Decryption of the archive's encrypted entries (the key is read from the user's own game executable and is not stored in this
//! repository).
//!
//! Facts (CONFIRMED against the engine, and checked on AEGS_Idris.xml and 150 random flagged entries):
//! * AES-128-CBC with one global key, IV = 16 zero bytes at the start of every entry, whole 16-byte blocks; then the usual
//!   decompression (zstd for method 100).  The stored size is a multiple of 16 and zero bytes follow the end of the zstd frame.
//! * The entry flag is NOT the zip flag bit 0 (always 0): each central-directory record has a 206-byte extra block, and the u16 at
//!   extra + 168 (tag 0x5002) is 1 for encrypted entries (4,276 of 1,379,308 in the live archive, all method 100 under Data/Scripts).
//! * The key sits in the executable near the byte pattern CA FE BE DE DA CE BE FA BE AF AB AD (addresses differ between builds, so
//!   it is found by that structure).  Older builds: two 8-byte halves, the second after the pattern and a run of zero bytes, the
//!   first 0x84 bytes before it.  Build of December 2026 (5.0): the 16 bytes together, 0x88 bytes after the start of the pattern (the old
//!   place now holds other data, which is why every encrypted entry came out as noise).  The layout is not trusted: every aligned
//!   window near the pattern is a candidate and the one that turns an entry's first block into a zstd frame is the key.

use crate::archive::release;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

pub const EXTRA_LEN: usize = 206;
pub const FLAG_OFFSET: usize = 168;
pub const MARK: [u8; 12] = [
    0xca, 0xfe, 0xbe, 0xde, 0xda, 0xce, 0xbe, 0xfa, 0xbe, 0xaf, 0xab, 0xad,
];
pub const HALF_GAP: usize = 0x84;

/// `$P4K_EXE`, or `Bin64/StarCitizen.exe` next to the archive.
pub fn exe_path(p4k_path: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("P4K_EXE") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let abs = std::fs::canonicalize(p4k_path).unwrap_or_else(|_| p4k_path.to_path_buf());
    abs.parent()
        .unwrap_or(Path::new(""))
        .join("Bin64")
        .join("StarCitizen.exe")
}

/// How much of the executable is searched before its pages are given back.
const SEARCHED: usize = 4 << 20;

/// Where `needle` next is in `hay`, from `from`. `passed` hears of each stretch (start, length) searched in vain, so that
/// the caller holding a mapped file can give its pages back: the search of an executable of hundreds of megabytes must not
/// hold all of it.
fn find(
    hay: &[u8],
    needle: &[u8],
    mut from: usize,
    passed: impl Fn(usize, usize),
) -> Option<usize> {
    while from + needle.len() <= hay.len() {
        // a window reaches as far into the next one as a match begun in it can
        let end = hay.len().min(from + SEARCHED + needle.len() - 1);
        let found = hay[from..end]
            .windows(needle.len())
            // the first byte alone rules out nearly all, much quicker than comparing every window
            .position(|w| w[0] == needle[0] && w == needle);
        if let Some(at) = found {
            return Some(from + at);
        }
        passed(from, SEARCHED);
        from += SEARCHED;
    }
    None
}

/// How far from the mark (in bytes, before and after) the key is looked for, and the step of the windows tried.  The key's place moved between
/// builds (two halves 0x84 apart, then one block 0x88 after the mark), so the structure only says where to look: `pick_key` tells which
/// candidate is the key by decrypting a real entry.
pub const CANDIDATE_BEFORE: usize = 0x100;
pub const CANDIDATE_AFTER: usize = 0x200;
pub const CANDIDATE_STEP: usize = 8;
pub const KEY_LEN: usize = 16;

/// The executable searched last, by path, length and time of change, and what was found: an archive opened again (a
/// reader that keeps nothing opens it for every piece of work) must not search it again. In memory only.
type Searched = (PathBuf, u64, Option<SystemTime>, Vec<[u8; 16]>);
static FOUND: Mutex<Option<Searched>> = Mutex::new(None);

/// The candidates for the archive key in the game executable, located by structure: the two-halves layout of older builds first, then every
/// aligned 16-byte window near the mark that is not all zero.  An error message when the mark is not in the executable.
pub fn find_keys(exe: &Path) -> Result<Vec<[u8; 16]>, String> {
    let f =
        std::fs::File::open(exe).map_err(|e| format!("cannot read {}: {}", exe.display(), e))?;
    let about = f.metadata().ok();
    let (length, changed) = (
        about.as_ref().map_or(0, |m| m.len()),
        about.and_then(|m| m.modified().ok()),
    );
    // held while searching: two archives opened at once search once
    let mut last = FOUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, _, _, keys)) = last
        .as_ref()
        .filter(|s| s.0 == exe && s.1 == length && s.2 == changed)
    {
        return Ok(keys.clone());
    }
    let m = unsafe { memmap2::Mmap::map(&f) }
        .map_err(|e| format!("cannot read {}: {}", exe.display(), e))?;
    let mut out: Vec<[u8; 16]> = vec![];
    let mut push = |w: &[u8]| {
        if w.len() == KEY_LEN && w.iter().any(|&b| b != 0) {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(w);
            if !out.contains(&key) {
                out.push(key);
            }
        }
    };
    // only of the mapping: giving back pages of ordinary memory would wipe it
    let passed = |at, len| release(&m, at, len);
    let mut at = find(&m, &MARK, 0, passed);
    let mut found = false;
    while let Some(a) = at {
        found = true;
        let mut half2 = a + MARK.len();
        // a run of zero bytes (40 in the live build), then the second half
        while half2 < m.len() && m[half2] == 0 {
            half2 += 1;
        }
        if half2 - a - MARK.len() >= 16 && half2 >= HALF_GAP && half2 + 8 <= m.len() {
            let mut key = [0u8; KEY_LEN];
            key[..8].copy_from_slice(&m[half2 - HALF_GAP..half2 - HALF_GAP + 8]);
            key[8..].copy_from_slice(&m[half2..half2 + 8]);
            push(&key);
        }
        let mut o = a.saturating_sub(CANDIDATE_BEFORE);
        while o <= a + CANDIDATE_AFTER && o + KEY_LEN <= m.len() {
            push(&m[o..o + KEY_LEN]);
            o += CANDIDATE_STEP;
        }
        at = find(&m, &MARK, a + 1, passed);
    }
    if found {
        *last = Some((exe.to_owned(), length, changed, out.clone()));
        Ok(out)
    } else {
        Err(format!(
            "the archive key is not in {} (unsupported build?)",
            exe.display()
        ))
    }
}

/// The candidate that decrypts `first` (the first bytes of an encrypted entry whose plain form starts with `magic`), if any.
pub fn pick_key(candidates: &[[u8; 16]], first: &[u8], magic: &[u8]) -> Option<[u8; 16]> {
    let head = &first[..first.len().min(KEY_LEN)];
    if head.len() < KEY_LEN || magic.len() > KEY_LEN {
        return None;
    }
    candidates
        .iter()
        .find(|k| decrypt(head, k).starts_with(magic))
        .copied()
}

/// AES-128-CBC with a zero IV over the whole 16-byte blocks of `data`.
pub fn decrypt(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    crate::aes::cbc_decrypt(data, key, [0; 16]).expect("16-byte key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_across_two_windows_is_found() {
        let mut hay = vec![0u8; 2 * SEARCHED + 100];
        for at in [0, SEARCHED - 5, SEARCHED, 2 * SEARCHED + 100 - MARK.len()] {
            hay.fill(0);
            hay[at..at + MARK.len()].copy_from_slice(&MARK);
            assert_eq!(find(&hay, &MARK, 0, |_, _| ()), Some(at));
            assert_eq!(find(&hay, &MARK, at + 1, |_, _| ()), None);
        }
    }

    #[test]
    fn the_key_is_the_candidate_that_makes_a_zstd_frame() {
        let key = [7u8; 16];
        let other = [9u8; 16];
        // encrypt one block (CBC, zero IV) holding a zstd magic
        let aes = crate::aes::Aes::new(&key).unwrap();
        let mut plain = [0u8; 16];
        plain[..4].copy_from_slice(&[0x28, 0xb5, 0x2f, 0xfd]);
        let enc = aes.encrypt_block(&plain);
        assert_eq!(pick_key(&[other, key], &enc, &plain[..4]), Some(key));
        assert_eq!(pick_key(&[other], &enc, &plain[..4]), None);
        assert_eq!(pick_key(&[key], &enc[..8], &plain[..4]), None);
    }
}
