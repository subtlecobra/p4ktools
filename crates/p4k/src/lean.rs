//! Reading a few entries of the archive with little memory, for programs that cannot hold [`crate::archive::P4k`]'s
//! index of every entry (hundreds of MB).
//!
//! The archive is mapped, the directory is walked for the names asked for and nothing else is kept, and an entry is
//! unpacked as it is read. The pages gone through are given back to the system as the reading goes on, so that they do
//! not add up. Encrypted entries are not read here.

use std::io::Read;
use std::path::Path;

use std::ops::Deref;
use std::sync::Arc;

use crate::archive::{
    central_directory, data_range, map, parse_record, record_name, records, release, unpacker,
    Entry, Error, Result, RELEASE_STEP,
};

pub struct Archive {
    mmap: memmap2::Mmap,
}

impl Archive {
    pub fn open(path: impl AsRef<Path>) -> Result<Archive> {
        Ok(Archive {
            mmap: map(path.as_ref())?,
        })
    }

    /// The entries called `names` (compared without case, `/` or `\`), each `None` when there is none. One walk of the
    /// directory, whatever the number of names.
    pub fn find(&self, names: &[&str]) -> Result<Vec<Option<Entry>>> {
        let wanted: Vec<Vec<u8>> = names
            .iter()
            .map(|n| folded(n.as_bytes()).collect())
            .collect();
        let mut found: Vec<Option<Entry>> = vec![None; names.len()];
        let (start, cd) = central_directory(&self.mmap)?;
        let mut released = 0usize;
        for at in records(cd) {
            let is = record_name(cd, at)
                .ok_or_else(|| Error::Bad("corrupt central directory".into()))?;
            for (i, want) in wanted.iter().enumerate() {
                if is.len() == want.len() && folded(is).eq(want.iter().copied()) {
                    found[i] = Some(parse_record(cd, at));
                }
            }
            if at - released >= RELEASE_STEP {
                release(&self.mmap, start + released, at - released);
                released = at;
            }
        }
        release(&self.mmap, start + released, cd.len() - released);
        Ok(found)
    }

    /// The entry called `name`, as [`Archive::find`] does for several.
    pub fn entry(&self, name: &str) -> Result<Option<Entry>> {
        Ok(self.find(&[name])?.pop().flatten())
    }

    /// The entry's contents, unpacked as they are read.
    pub fn reader(&self, entry: &Entry) -> Result<Box<dyn Read + '_>> {
        unpack(self, entry)
    }

    /// As [`Archive::reader`], for a reader that keeps the archive with it.
    pub fn stream(self: Arc<Self>, entry: &Entry) -> Result<Box<dyn Read>> {
        unpack(self, entry)
    }

    /// The whole of a small entry.
    pub fn read(&self, entry: &Entry) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(entry.size as usize);
        self.reader(entry)?
            .take(entry.size + 1)
            .read_to_end(&mut out)
            .map_err(|e| Error::Bad(format!("{}: {}", entry.name, e)))?;
        if out.len() as u64 != entry.size {
            return Err(Error::Bad(format!("size mismatch: {}", entry.name)));
        }
        Ok(out)
    }
}

fn unpack<'a>(
    archive: impl Deref<Target = Archive> + 'a,
    entry: &Entry,
) -> Result<Box<dyn Read + 'a>> {
    if entry.encrypted() {
        return Err(Error::Unreadable(format!("encrypted: {}", entry.name)));
    }
    let range = data_range(&archive.mmap, entry)?;
    if range.len() as u64 != entry.comp_size {
        return Err(Error::Bad(format!("truncated: {}", entry.name)));
    }
    let packed = Packed {
        archive,
        at: range.start,
        end: range.end,
        released: range.start,
    };
    unpacker(entry, packed)
}

fn folded(name: &[u8]) -> impl Iterator<Item = u8> + '_ {
    name.iter().map(|&b| {
        if b == b'\\' {
            b'/'
        } else {
            b.to_ascii_lowercase()
        }
    })
}

/// The packed bytes of an entry, read out of the mapping.
struct Packed<A> {
    archive: A,
    at: usize,
    end: usize,
    released: usize,
}

impl<A: Deref<Target = Archive>> Read for Packed<A> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = out.len().min(self.end - self.at);
        out[..n].copy_from_slice(&self.archive.mmap[self.at..self.at + n]);
        self.at += n;
        if self.at - self.released >= RELEASE_STEP || (n > 0 && self.at == self.end) {
            release(&self.archive.mmap, self.released, self.at - self.released);
            self.released = self.at;
        }
        Ok(n)
    }
}
