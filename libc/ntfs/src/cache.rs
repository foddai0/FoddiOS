//! Reads at any byte, with the pages of small reads kept: records, index
//! blocks and runs are read again and again.

use crate::{Device, Error};
use alloc::vec::Vec;

const PAGE: usize = 4096;
const PAGES: usize = 256;

struct Page {
    /// Which page of the volume.
    number: u64,
    used: u64,
    data: Vec<u8>,
}

pub struct Cached<D> {
    dev: D,
    /// Bytes of the volume.
    size: u64,
    pages: Vec<Page>,
    clock: u64,
}

impl<D: Device> Cached<D> {
    pub fn new(dev: D, size: u64) -> Cached<D> {
        Cached { dev, size, pages: Vec::new(), clock: 0 }
    }

    pub fn device(&self) -> &D {
        &self.dev
    }

    /// The page's place in `pages`, read from the disk if needed.
    fn page(&mut self, number: u64) -> Result<usize, Error> {
        self.clock += 1;
        if let Some(i) = self.pages.iter().position(|p| p.number == number) {
            self.pages[i].used = self.clock;
            return Ok(i);
        }
        let at = number * PAGE as u64;
        // The volume may end inside its last page.
        let len = (self.size - at).min(PAGE as u64) as usize / 512 * 512;
        let mut data = alloc::vec![0; PAGE];
        self.dev.read(at, &mut data[..len])?;
        let page = Page { number, used: self.clock, data };
        if self.pages.len() < PAGES {
            self.pages.push(page);
            return Ok(self.pages.len() - 1);
        }
        let oldest = (0..PAGES).min_by_key(|&i| self.pages[i].used).unwrap_or(0);
        self.pages[oldest] = page;
        Ok(oldest)
    }

    /// Fills `out` from byte `at` of the volume.
    pub fn read(&mut self, mut at: u64, mut out: &mut [u8]) -> Result<(), Error> {
        if at.checked_add(out.len() as u64).is_none_or(|end| end > self.size) {
            return Err(Error::Corrupt);
        }
        while !out.is_empty() {
            let skip = (at % PAGE as u64) as usize;
            // Whole pages of a large read go straight to the caller.
            let n = if skip == 0 && out.len() >= 4 * PAGE {
                let n = out.len() / PAGE * PAGE;
                self.dev.read(at, &mut out[..n])?;
                n
            } else {
                let i = self.page(at / PAGE as u64)?;
                let n = (PAGE - skip).min(out.len());
                out[..n].copy_from_slice(&self.pages[i].data[skip..skip + n]);
                n
            };
            at += n as u64;
            out = &mut out[n..];
        }
        Ok(())
    }
}
