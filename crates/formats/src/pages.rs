//! A file too large to hold, read a few pages at a time from a stream that can only go forwards (a compressed entry of
//! an archive): what is asked for and not at hand is noted, and [`Pages::fetch`] reads all of it in one pass.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read};
use std::ops::Range;

const PAGE: usize = 1024;

/// Gives the file from its start.
pub type Source = Box<dyn Fn() -> io::Result<Box<dyn Read>> + Send>;

/// The pages read so far, and those found missing.
pub struct Pages {
    length: usize,
    open: Source,
    held: HashMap<usize, Box<[u8]>>,
    missing: RefCell<BTreeSet<usize>>,
}

impl Pages {
    pub fn new(length: usize, open: Source) -> Pages {
        Pages {
            length,
            open,
            held: HashMap::new(),
            missing: RefCell::default(),
        }
    }

    /// The length of the whole file.
    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Note a range as needed; true when all of it is at hand.
    pub fn want(&self, range: Range<usize>) -> bool {
        let range = range.start..range.end.min(self.length);
        let mut all = true;
        for page in range.start / PAGE..range.end.div_ceil(PAGE) {
            if !self.held.contains_key(&page) {
                self.missing.borrow_mut().insert(page);
                all = false;
            }
        }
        all
    }

    /// Fill `out` from `at`; `None` past the end, or when not all of it is at hand (then it is noted).
    pub fn read(&self, at: usize, out: &mut [u8]) -> Option<()> {
        let end = at
            .checked_add(out.len())
            .filter(|end| *end <= self.length)?;
        if !self.want(at..end) {
            return None;
        }
        let mut done = 0;
        while done < out.len() {
            let from = at + done;
            let page = &self.held[&(from / PAGE)];
            let n = (page.len() - from % PAGE).min(out.len() - done);
            out[done..done + n].copy_from_slice(&page[from % PAGE..from % PAGE + n]);
            done += n;
        }
        Some(())
    }

    /// The bytes from `at` up to a zero, before `limit`; `None` when there is no zero, or a page of them is not at
    /// hand (then it is noted).
    pub fn until_zero(&self, mut at: usize, limit: usize) -> Option<Vec<u8>> {
        let limit = limit.min(self.length);
        let mut out = Vec::new();
        while at < limit {
            if !self.want(at..at + 1) {
                return None;
            }
            let page = &self.held[&(at / PAGE)][at % PAGE..];
            let page = &page[..page.len().min(limit - at)];
            match page.iter().position(|&b| b == 0) {
                Some(end) => {
                    out.extend_from_slice(&page[..end]);
                    return Some(out);
                }
                None => out.extend_from_slice(page),
            }
            at += page.len();
        }
        None
    }

    /// Let go of the pages wholly inside `range`: they are read again if asked for again.
    pub fn forget(&mut self, range: Range<usize>) {
        let inside = range.start.div_ceil(PAGE)..range.end / PAGE;
        self.held.retain(|page, _| !inside.contains(page));
    }

    /// Whether something was asked for that is not at hand.
    pub fn missed(&self) -> bool {
        !self.missing.borrow().is_empty()
    }

    /// Read the missing pages, in one pass over the file.
    pub fn fetch(&mut self) -> io::Result<()> {
        let missing = std::mem::take(self.missing.get_mut());
        if missing.is_empty() {
            return Ok(());
        }
        let mut from = (self.open)()?;
        let mut at = 0;
        for page in missing {
            let start = page * PAGE;
            io::copy(
                &mut from.by_ref().take((start - at) as u64),
                &mut io::sink(),
            )?;
            let mut bytes = vec![0; PAGE.min(self.length - start)].into_boxed_slice();
            from.read_exact(&mut bytes)?;
            at = start + bytes.len();
            self.held.insert(page, bytes);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn asks_then_reads() {
        let file: Vec<u8> = (0..3 * PAGE + 10).map(|i| (i % 251) as u8).collect();
        let copy = file.clone();
        let mut pages = Pages::new(
            file.len(),
            Box::new(move || Ok(Box::new(Cursor::new(copy.clone())))),
        );
        let mut across = [0; 8];
        let mut tail = [0; 4];
        assert!(pages.read(PAGE - 4, &mut across).is_none());
        assert!(pages.read(file.len() - 4, &mut tail).is_none());
        assert!(pages.missed());
        pages.fetch().unwrap();
        assert!(!pages.missed());
        pages.read(PAGE - 4, &mut across).unwrap();
        pages.read(file.len() - 4, &mut tail).unwrap();
        assert_eq!(across, file[PAGE - 4..PAGE + 4]);
        assert_eq!(tail, file[file.len() - 4..]);
        assert!(pages.read(file.len() - 3, &mut tail).is_none());
        assert!(!pages.missed()); // past the end is not something to fetch
    }
}
