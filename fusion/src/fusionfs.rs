//! fusionFS v1: a small persistent filesystem over any `BlockDevice`.
//!
//! On-disk layout (all integers little-endian):
//!
//! ```text
//! block 0       superblock
//! blocks 1..=4  32 fixed-size inodes (64 bytes each)
//! blocks 5..    contiguous file-data extents
//! ```
//!
//! An inode owns one contiguous extent. Growing a file uses its current tail
//! when possible or relocates it to the first free run. Free space is derived
//! from live inodes, so there is no second allocation bitmap to disagree with
//! the metadata after a remount. Metadata writes are synchronous.

use crate::vfs::{BlockDevice, Error, BLOCK_SIZE};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const MAGIC: &[u8; 8] = b"FUSIONFS";
const VERSION: u32 = 1;
pub const MAX_INODES: usize = 32;
pub const NAME_CAP: usize = 32;
const INODE_SIZE: usize = 64;
const INODE_TABLE_BLOCKS: u64 = (MAX_INODES * INODE_SIZE) as u64 / BLOCK_SIZE as u64;
const INODE_TABLE_BYTES: usize = INODE_TABLE_BLOCKS as usize * BLOCK_SIZE;
const DATA_START: u64 = 1 + INODE_TABLE_BLOCKS;

#[derive(Clone, Copy)]
struct Superblock {
    total_blocks: u64,
    data_start: u64,
}

impl Superblock {
    fn encode(self) -> [u8; BLOCK_SIZE] {
        let mut block = [0u8; BLOCK_SIZE];
        block[0..8].copy_from_slice(MAGIC);
        put32(&mut block, 8, VERSION);
        put32(&mut block, 12, BLOCK_SIZE as u32);
        put64(&mut block, 16, self.total_blocks);
        put32(&mut block, 24, MAX_INODES as u32);
        put32(&mut block, 28, INODE_TABLE_BLOCKS as u32);
        put64(&mut block, 32, self.data_start);
        block
    }

    fn decode(block: &[u8; BLOCK_SIZE], device_blocks: u64) -> Result<Self, Error> {
        if &block[0..8] != MAGIC
            || get32(block, 8) != VERSION
            || get32(block, 12) != BLOCK_SIZE as u32
            || get32(block, 24) != MAX_INODES as u32
            || get32(block, 28) != INODE_TABLE_BLOCKS as u32
        {
            return Err(Error::Corrupt);
        }
        let sb = Self {
            total_blocks: get64(block, 16),
            data_start: get64(block, 32),
        };
        if sb.total_blocks != device_blocks
            || sb.data_start != DATA_START
            || sb.total_blocks <= sb.data_start
        {
            return Err(Error::Corrupt);
        }
        Ok(sb)
    }
}

#[derive(Clone, Copy)]
struct Inode {
    used: bool,
    name_len: u8,
    name: [u8; NAME_CAP],
    start: u64,
    len: u64,
    capacity: u64,
}

impl Inode {
    const EMPTY: Self = Self {
        used: false,
        name_len: 0,
        name: [0; NAME_CAP],
        start: 0,
        len: 0,
        capacity: 0,
    };

    fn name(&self) -> Result<&str, Error> {
        core::str::from_utf8(&self.name[..self.name_len as usize]).map_err(|_| Error::Corrupt)
    }

    fn matches(&self, name: &str) -> bool {
        self.used && self.name().map(|n| n == name).unwrap_or(false)
    }

    fn encode(self, out: &mut [u8]) {
        out.fill(0);
        out[0] = self.used as u8;
        out[1] = self.name_len;
        out[2..2 + NAME_CAP].copy_from_slice(&self.name);
        put64(out, 34, self.start);
        put64(out, 42, self.len);
        put64(out, 50, self.capacity);
    }

    fn decode(input: &[u8]) -> Result<Self, Error> {
        if input[0] == 0 {
            return Ok(Self::EMPTY);
        }
        if input[0] != 1 || input[1] == 0 || input[1] as usize > NAME_CAP {
            return Err(Error::Corrupt);
        }
        let mut name = [0u8; NAME_CAP];
        name.copy_from_slice(&input[2..2 + NAME_CAP]);
        let inode = Self {
            used: true,
            name_len: input[1],
            name,
            start: get64(input, 34),
            len: get64(input, 42),
            capacity: get64(input, 50),
        };
        // Validate UTF-8 now, not on an app-facing read path later.
        inode.name()?;
        Ok(inode)
    }
}

pub struct FusionFs<D: BlockDevice> {
    device: D,
    superblock: Superblock,
    inodes: [Inode; MAX_INODES],
}

impl<D: BlockDevice> FusionFs<D> {
    /// Erase the namespace and write a fresh superblock and inode table.
    pub fn format(mut device: D) -> Result<Self, Error> {
        let total_blocks = device.block_count();
        if total_blocks <= DATA_START {
            return Err(Error::NoSpace);
        }
        let superblock = Superblock {
            total_blocks,
            data_start: DATA_START,
        };
        device.write_block(0, &superblock.encode())?;
        let zero = [0u8; BLOCK_SIZE];
        for block in 1..DATA_START {
            device.write_block(block, &zero)?;
        }
        Ok(Self {
            device,
            superblock,
            inodes: [Inode::EMPTY; MAX_INODES],
        })
    }

    /// Validate and load all metadata. No files are cached: reads and writes
    /// after this point go to the same device, which proves remount persistence.
    pub fn mount(device: D) -> Result<Self, Error> {
        let mut block = [0u8; BLOCK_SIZE];
        device.read_block(0, &mut block)?;
        let superblock = Superblock::decode(&block, device.block_count())?;
        let mut table = [0u8; INODE_TABLE_BYTES];
        for index in 0..INODE_TABLE_BLOCKS as usize {
            device.read_block(1 + index as u64, &mut block)?;
            table[index * BLOCK_SIZE..(index + 1) * BLOCK_SIZE].copy_from_slice(&block);
        }
        let mut inodes = [Inode::EMPTY; MAX_INODES];
        for index in 0..MAX_INODES {
            let start = index * INODE_SIZE;
            inodes[index] = Inode::decode(&table[start..start + INODE_SIZE])?;
            let inode = inodes[index];
            if inode.used {
                validate_extent(&inode, &superblock)?;
                for previous in &inodes[..index] {
                    if previous.used && previous.name()? == inode.name()? {
                        return Err(Error::Corrupt);
                    }
                }
            }
        }
        Ok(Self {
            device,
            superblock,
            inodes,
        })
    }

    /// All operations already flushed synchronously; releasing the device is
    /// therefore sufficient for an unmount/remount cycle.
    pub fn unmount(self) -> D {
        self.device
    }

    fn validate_name(name: &str) -> Result<(), Error> {
        if name.is_empty()
            || name.len() > NAME_CAP
            || name.as_bytes().contains(&0)
            || name.contains('/')
        {
            Err(Error::InvalidName)
        } else {
            Ok(())
        }
    }

    fn index(&self, name: &str) -> Result<usize, Error> {
        self.inodes
            .iter()
            .position(|inode| inode.matches(name))
            .ok_or(Error::NotFound)
    }

    fn flush_inodes(&mut self) -> Result<(), Error> {
        let mut table = [0u8; INODE_TABLE_BYTES];
        for (index, inode) in self.inodes.iter().enumerate() {
            let start = index * INODE_SIZE;
            inode.encode(&mut table[start..start + INODE_SIZE]);
        }
        let mut block = [0u8; BLOCK_SIZE];
        for index in 0..INODE_TABLE_BLOCKS as usize {
            block.copy_from_slice(&table[index * BLOCK_SIZE..(index + 1) * BLOCK_SIZE]);
            self.device.write_block(1 + index as u64, &block)?;
        }
        Ok(())
    }

    pub fn create(&mut self, name: &str) -> Result<(), Error> {
        Self::validate_name(name)?;
        if self.index(name).is_ok() {
            return Err(Error::AlreadyExists);
        }
        let index = self
            .inodes
            .iter()
            .position(|inode| !inode.used)
            .ok_or(Error::NoSpace)?;
        let mut inode = Inode {
            used: true,
            name_len: name.len() as u8,
            ..Inode::EMPTY
        };
        inode.name[..name.len()].copy_from_slice(name.as_bytes());
        self.inodes[index] = inode;
        self.flush_inodes()
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, Error> {
        let inode = self.inodes[self.index(name)?];
        self.read_extent(inode.start, inode.len as usize)
    }

    /// Replace a file's bytes. The extent grows in place when its allocation
    /// is large enough; otherwise a new run is written before metadata points
    /// at it. This is not a journal, but relocation preserves the old extent
    /// if a data write fails before the inode flush.
    pub fn write(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let index = self.index(name)?;
        let old = self.inodes[index];
        let blocks = blocks_for(data.len())?;
        if blocks > self.superblock.total_blocks - self.superblock.data_start {
            return Err(Error::NoSpace);
        }

        let (start, capacity) = if blocks <= old.capacity {
            (old.start, old.capacity)
        } else {
            let start = self.find_free_extent(blocks, Some(index))?;
            self.write_extent(start, data)?;
            (start, blocks)
        };
        if blocks <= old.capacity && blocks != 0 {
            self.write_extent(start, data)?;
        }

        let mut updated = old;
        updated.start = start;
        updated.len = data.len() as u64;
        updated.capacity = capacity;
        self.inodes[index] = updated;
        self.flush_inodes()
    }

    pub fn append(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let mut bytes = self.read(name)?;
        bytes.extend_from_slice(data);
        self.write(name, &bytes)
    }

    pub fn delete(&mut self, name: &str) -> Result<(), Error> {
        let index = self.index(name)?;
        self.inodes[index] = Inode::EMPTY;
        self.flush_inodes()
    }

    pub fn list(&self) -> Vec<String> {
        self.inodes
            .iter()
            .filter(|inode| inode.used)
            .filter_map(|inode| inode.name().ok().map(ToString::to_string))
            .collect()
    }

    fn find_free_extent(&self, blocks: u64, exclude: Option<usize>) -> Result<u64, Error> {
        let last = self.superblock.total_blocks - blocks;
        for candidate in self.superblock.data_start..=last {
            let end = candidate + blocks;
            let overlaps = self.inodes.iter().enumerate().any(|(index, inode)| {
                if !inode.used || Some(index) == exclude || inode.capacity == 0 {
                    return false;
                }
                candidate < inode.start + inode.capacity && inode.start < end
            });
            if !overlaps {
                return Ok(candidate);
            }
        }
        Err(Error::NoSpace)
    }

    fn read_extent(&self, start: u64, len: usize) -> Result<Vec<u8>, Error> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(len);
        let mut block = [0u8; BLOCK_SIZE];
        let count = blocks_for(len)?;
        for index in 0..count {
            self.device.read_block(start + index, &mut block)?;
            let offset = index as usize * BLOCK_SIZE;
            let take = BLOCK_SIZE.min(len - offset);
            out.extend_from_slice(&block[..take]);
        }
        Ok(out)
    }

    fn write_extent(&mut self, start: u64, data: &[u8]) -> Result<(), Error> {
        let count = blocks_for(data.len())?;
        let mut block = [0u8; BLOCK_SIZE];
        for index in 0..count {
            block.fill(0);
            let offset = index as usize * BLOCK_SIZE;
            let take = BLOCK_SIZE.min(data.len() - offset);
            block[..take].copy_from_slice(&data[offset..offset + take]);
            self.device.write_block(start + index, &block)?;
        }
        Ok(())
    }
}

fn validate_extent(inode: &Inode, sb: &Superblock) -> Result<(), Error> {
    if inode.capacity == 0 {
        return if inode.start == 0 && inode.len == 0 {
            Ok(())
        } else {
            Err(Error::Corrupt)
        };
    }
    let end = inode.start.checked_add(inode.capacity).ok_or(Error::Corrupt)?;
    if inode.start < sb.data_start
        || end > sb.total_blocks
        || inode.len > inode.capacity.saturating_mul(BLOCK_SIZE as u64)
    {
        Err(Error::Corrupt)
    } else {
        Ok(())
    }
}

fn blocks_for(len: usize) -> Result<u64, Error> {
    if len == 0 {
        Ok(0)
    } else {
        ((len - 1) / BLOCK_SIZE + 1).try_into().map_err(|_| Error::NoSpace)
    }
}

fn get32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap_or([0; 4]))
}

fn get64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap_or([0; 8]))
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
