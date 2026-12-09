//! Deterministic in-memory block device used by fusionFS ktests.
//!
//! Unlike `MemoryVfs`, this stores raw sectors and knows nothing about files.
//! Formatting, metadata serialization, and remounts therefore exercise the
//! exact same filesystem code as a physical disk.

use crate::vfs::{BlockDevice, Error, BLOCK_SIZE};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone)]
pub struct RamDisk {
    bytes: Vec<u8>,
}

impl RamDisk {
    pub fn new(blocks: usize) -> Self {
        Self {
            bytes: vec![0; blocks.saturating_mul(BLOCK_SIZE)],
        }
    }

    fn range(&self, block: u64, len: usize) -> Result<core::ops::Range<usize>, Error> {
        if len != BLOCK_SIZE {
            return Err(Error::InvalidBuffer);
        }
        let start = (block as usize)
            .checked_mul(BLOCK_SIZE)
            .ok_or(Error::OutOfBounds)?;
        let end = start.checked_add(BLOCK_SIZE).ok_or(Error::OutOfBounds)?;
        if end > self.bytes.len() {
            Err(Error::OutOfBounds)
        } else {
            Ok(start..end)
        }
    }
}

impl BlockDevice for RamDisk {
    fn read_block(&self, block: u64, buf: &mut [u8]) -> Result<(), Error> {
        let range = self.range(block, buf.len())?;
        buf.copy_from_slice(&self.bytes[range]);
        Ok(())
    }

    fn write_block(&mut self, block: u64, buf: &[u8]) -> Result<(), Error> {
        let range = self.range(block, buf.len())?;
        self.bytes[range].copy_from_slice(buf);
        Ok(())
    }

    fn block_count(&self) -> u64 {
        (self.bytes.len() / BLOCK_SIZE) as u64
    }
}
