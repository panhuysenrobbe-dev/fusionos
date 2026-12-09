//! Architecture-neutral storage contracts and the in-memory VFS fallback.
//!
//! `BlockDevice` is the only interface fusionFS needs from storage hardware.
//! A VirtIO disk, a future UFS controller, and the CI RamDisk all implement
//! the same fixed-sector contract; no filesystem code contains x86 I/O.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// fusionFS and all current block drivers use 512-byte logical sectors.
pub const BLOCK_SIZE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotFound,
    AlreadyExists,
    InvalidName,
    InvalidBuffer,
    OutOfBounds,
    NoSpace,
    NotMounted,
    Corrupt,
    Unsupported,
    Timeout,
    Io,
}

/// A synchronous, sector-addressed storage device.
///
/// Implementations must either complete the whole transfer or return an
/// error. Partial sector reads/writes are not part of this contract.
pub trait BlockDevice: Send {
    fn read_block(&self, block: u64, buf: &mut [u8]) -> Result<(), Error>;
    fn write_block(&mut self, block: u64, buf: &[u8]) -> Result<(), Error>;

    /// Number of addressable 512-byte sectors. Formatting refuses devices
    /// too small for the fusionFS metadata and at least one data sector.
    fn block_count(&self) -> u64;
}

impl<T: BlockDevice + ?Sized> BlockDevice for alloc::boxed::Box<T> {
    fn read_block(&self, block: u64, buf: &mut [u8]) -> Result<(), Error> {
        (**self).read_block(block, buf)
    }

    fn write_block(&mut self, block: u64, buf: &[u8]) -> Result<(), Error> {
        (**self).write_block(block, buf)
    }

    fn block_count(&self) -> u64 {
        (**self).block_count()
    }
}

/// Borrowed forwarding lets storage probe/mount validate a device without
/// consuming it, so a failed mount can still be followed by `format()`.
impl<T: BlockDevice + ?Sized> BlockDevice for &mut T {
    fn read_block(&self, block: u64, buf: &mut [u8]) -> Result<(), Error> {
        (**self).read_block(block, buf)
    }

    fn write_block(&mut self, block: u64, buf: &[u8]) -> Result<(), Error> {
        (**self).write_block(block, buf)
    }

    fn block_count(&self) -> u64 {
        (**self).block_count()
    }
}

/// One file in the volatile VFS. Clones own their name and bytes, so callers
/// never retain references into the VFS or its lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub data: Vec<u8>,
}

/// A small flat-namespace VFS used when no disk is present.
///
/// It deliberately implements the same create/read/write/delete semantics as
/// the persistent backend. It is not a second on-disk format and does not
/// pretend to survive a reboot.
#[derive(Default)]
pub struct MemoryVfs {
    files: Vec<File>,
}

impl MemoryVfs {
    pub const fn new() -> Self {
        Self { files: Vec::new() }
    }

    fn validate_name(name: &str) -> Result<(), Error> {
        if name.is_empty()
            || name.len() > 32
            || name.as_bytes().contains(&0)
            || name.contains('/')
        {
            Err(Error::InvalidName)
        } else {
            Ok(())
        }
    }

    fn index(&self, name: &str) -> Result<usize, Error> {
        self.files
            .iter()
            .position(|file| file.name == name)
            .ok_or(Error::NotFound)
    }

    pub fn create(&mut self, name: &str) -> Result<(), Error> {
        Self::validate_name(name)?;
        if self.index(name).is_ok() {
            return Err(Error::AlreadyExists);
        }
        self.files.push(File {
            name: name.to_string(),
            data: Vec::new(),
        });
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, Error> {
        let index = self.index(name)?;
        Ok(self.files[index].data.clone())
    }

    pub fn write(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let index = self.index(name)?;
        self.files[index].data.clear();
        self.files[index].data.extend_from_slice(data);
        Ok(())
    }

    pub fn append(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let index = self.index(name)?;
        self.files[index].data.extend_from_slice(data);
        Ok(())
    }

    pub fn delete(&mut self, name: &str) -> Result<(), Error> {
        let index = self.index(name)?;
        self.files.remove(index);
        Ok(())
    }

    pub fn list(&self) -> Vec<String> {
        self.files.iter().map(|file| file.name.clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}
