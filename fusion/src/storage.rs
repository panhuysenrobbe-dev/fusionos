//! Part 8.4/8.5: persistent Notes and Settings.
//!
//! The rest of the kernel sees the existing Notes/Settings APIs. This module
//! owns fusionFS on virtio-blk when a disk exists, or on a volatile RamDisk
//! when none does. Store locks are always released before a persistence hook
//! enters this module. `MemoryVfs` remains only an init/remount temporary and
//! a last-resort fallback if even RamDisk formatting cannot allocate.

use crate::apps::notes_store;
use crate::drivers::{ramdisk::RamDisk, virtio_blk};
use crate::fusionfs::FusionFs;
use crate::spinlock::SpinLock;
use crate::ui::settings::{self, SettingsSnapshot};
use crate::ui::theme::{Accent, Theme};
use crate::vfs::{BlockDevice, Error, MemoryVfs};
use crate::println;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const SETTINGS_FILE: &str = "settings";
const NOTE_PREFIX: &str = "note.";
const SETTINGS_MAGIC: &[u8; 4] = b"FSET";
const SETTINGS_VERSION: u8 = 1;
const SETTINGS_LEN: usize = 34;

/// Both backends expose flat files with create/read/write/delete semantics.
/// The trait object is the block device, not the filesystem: fusionFS and its
/// extent logic remain identical for RamDisk, virtio-blk, and a future UFS
/// driver.
enum Backend {
    /// Temporary state during init/remount and last-resort allocation failure.
    Memory(MemoryVfs),
    Fusion {
        fs: FusionFs<Box<dyn BlockDevice>>,
        /// True only for the PCI device. RamDisk also runs fusionFS, but must
        /// never make the hardware integration test claim a real-disk pass.
        virtio: bool,
    },
}

impl Backend {
    fn create(&mut self, name: &str) -> Result<(), Error> {
        match self {
            Self::Memory(vfs) => vfs.create(name),
            Self::Fusion { fs, .. } => fs.create(name),
        }
    }

    fn read(&self, name: &str) -> Result<Vec<u8>, Error> {
        match self {
            Self::Memory(vfs) => vfs.read(name),
            Self::Fusion { fs, .. } => fs.read(name),
        }
    }

    fn write_file(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        match self.create(name) {
            Ok(()) | Err(Error::AlreadyExists) => {}
            Err(error) => return Err(error),
        }
        match self {
            Self::Memory(vfs) => vfs.write(name, data),
            Self::Fusion { fs, .. } => fs.write(name, data),
        }
    }

    fn delete(&mut self, name: &str) -> Result<(), Error> {
        match self {
            Self::Memory(vfs) => vfs.delete(name),
            Self::Fusion { fs, .. } => fs.delete(name),
        }
    }

    fn delete_if_present(&mut self, name: &str) -> Result<(), Error> {
        match self.delete(name) {
            Ok(()) | Err(Error::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn list(&self) -> Vec<String> {
        match self {
            Self::Memory(vfs) => vfs.list(),
            Self::Fusion { fs, .. } => fs.list(),
        }
    }
}

static BACKEND: SpinLock<Backend> = SpinLock::new(Backend::Memory(MemoryVfs::new()));

/// Mount an existing fusionFS volume. A blank or damaged volume is formatted
/// rather than making the kernel unbootable; this is the initial v1 recovery
/// policy, not a journal or data-repair guarantee.
fn open_disk(mut disk: Box<dyn BlockDevice>) -> Result<(Backend, bool), Error> {
    // Validate through a temporary borrow so an error does not consume the
    // device. The successful path mounts again with owned device ownership.
    let valid = match FusionFs::mount(&mut disk) {
        Ok(fs) => {
            drop(fs);
            true
        }
        Err(_) => false,
    };
    if valid {
        Ok((Backend::Fusion { fs: FusionFs::mount(disk)?, virtio: true }, false))
    } else {
        Ok((Backend::Fusion { fs: FusionFs::format(disk)?, virtio: true }, true))
    }
}

/// No-disk runs still exercise the complete fusionFS/remount path. The RAM
/// sectors disappear on reboot, unlike the real VirtIO disk's sectors.
fn ramdisk_fallback() -> Backend {
    let disk = Box::new(RamDisk::new(64)) as Box<dyn BlockDevice>;
    match FusionFs::format(disk) {
        Ok(fs) => Backend::Fusion { fs, virtio: false },
        Err(error) => {
            println!("[warn] storage: RamDisk format failed ({:?}); using MemoryVfs", error);
            Backend::Memory(MemoryVfs::new())
        }
    }
}

/// Probe persistent storage and restore all kernel-side stores. Called after
/// heap/scheduler/UI initialization and before any application can run.
pub fn init() {
    let mut backend = match virtio_blk::probe() {
        Ok(Some(disk)) => match open_disk(Box::new(disk)) {
            Ok((backend, formatted)) => {
                if formatted {
                    println!("[ ok ] storage: blank/corrupt virtio disk formatted as fusionFS");
                } else {
                    println!("[ ok ] storage: fusionFS mounted on virtio-blk");
                }
                backend
            }
            Err(error) => {
                println!("[warn] storage: disk mount/format failed ({:?}); using RamDisk", error);
                ramdisk_fallback()
            }
        },
        Ok(None) => {
            println!("[info] storage: no virtio-blk disk; using volatile fusionFS RamDisk");
            ramdisk_fallback()
        }
        Err(error) => {
            println!("[warn] storage: virtio probe failed ({:?}); using RamDisk", error);
            ramdisk_fallback()
        }
    };
    // Swap before restoring: no persistence hook runs during restore, and
    // subsequent app mutations immediately use the selected backend.
    core::mem::swap(&mut *BACKEND.lock(), &mut backend);
    restore();
}

/// Whether boot actually discovered and mounted the PCI VirtIO block device.
/// The conditional hardware test uses this, not merely "is fusionFS active".
pub fn has_virtio_disk() -> bool {
    matches!(&*BACKEND.lock(), Backend::Fusion { virtio: true, .. })
}

/// Sorted app-facing namespace snapshot. The backend is the same mounted
/// fusionFS instance used by Notes and Settings, including virtio-blk when
/// present; Files does not maintain a second VFS or a synthetic file list.
pub fn list_files() -> Vec<String> {
    let mut names = BACKEND.lock().list();
    names.sort();
    names
}

/// Read one persisted file through the active VFS/fusionFS backend.
pub fn read_file(name: &str) -> Result<Vec<u8>, Error> {
    BACKEND.lock().read(name)
}

/// Write a complete app file. The Files UI is read-only for now, while this
/// small storage building block supports deterministic tests and later import.
pub fn write_file(name: &str, data: &[u8]) -> Result<(), Error> {
    BACKEND.lock().write_file(name, data)
}

/// Remove an app file without hiding a missing-file error from its caller.
pub fn delete_file(name: &str) -> Result<(), Error> {
    BACKEND.lock().delete(name)
}

/// Persist one note as raw UTF-8. Its id lives in the filename, allowing the
/// monotonic id sequence to be reconstructed without another metadata file.
pub fn persist_note(id: u32, text: &str) {
    let name = format!("{}{}", NOTE_PREFIX, id);
    if let Err(error) = BACKEND.lock().write_file(&name, text.as_bytes()) {
        println!("[warn] storage: could not persist note {} ({:?})", id, error);
    }
}

/// Remove every note file, including files for notes no longer in RAM.
pub fn clear_notes() {
    let names: Vec<String> = BACKEND
        .lock()
        .list()
        .into_iter()
        .filter(|name| name.starts_with(NOTE_PREFIX))
        .collect();
    let mut backend = BACKEND.lock();
    for name in names {
        if let Err(error) = backend.delete_if_present(&name) {
            println!("[warn] storage: could not delete {} ({:?})", name, error);
        }
    }
}

fn encode_settings(snapshot: &SettingsSnapshot) -> [u8; SETTINGS_LEN] {
    let mut bytes = [0u8; SETTINGS_LEN];
    bytes[0..4].copy_from_slice(SETTINGS_MAGIC);
    bytes[4] = SETTINGS_VERSION;
    bytes[5] = match snapshot.theme {
        Theme::Dark => 0,
        Theme::Light => 1,
    };
    bytes[6] = match snapshot.accent {
        Accent::Coral => 0,
        Accent::Blue => 1,
        Accent::Green => 2,
    };
    bytes[7] = snapshot.reduced_motion as u8;
    bytes[8] = snapshot.sound as u8;
    bytes[9] = snapshot.name_len as u8;
    bytes[10..10 + snapshot.name_len].copy_from_slice(&snapshot.name[..snapshot.name_len]);
    bytes
}

fn decode_settings(bytes: &[u8]) -> Result<SettingsSnapshot, Error> {
    if bytes.len() != SETTINGS_LEN
        || &bytes[0..4] != SETTINGS_MAGIC
        || bytes[4] != SETTINGS_VERSION
        || bytes[7] > 1
        || bytes[8] > 1
        || bytes[9] as usize > settings::NAME_CAP
    {
        return Err(Error::Corrupt);
    }
    let name_len = bytes[9] as usize;
    core::str::from_utf8(&bytes[10..10 + name_len]).map_err(|_| Error::Corrupt)?;
    let mut name = [0u8; settings::NAME_CAP];
    name[..name_len].copy_from_slice(&bytes[10..10 + name_len]);
    Ok(SettingsSnapshot {
        theme: match bytes[5] {
            0 => Theme::Dark,
            1 => Theme::Light,
            _ => return Err(Error::Corrupt),
        },
        accent: match bytes[6] {
            0 => Accent::Coral,
            1 => Accent::Blue,
            2 => Accent::Green,
            _ => return Err(Error::Corrupt),
        },
        reduced_motion: bytes[7] != 0,
        sound: bytes[8] != 0,
        name,
        name_len,
    })
}

/// Snapshot and persist Settings after its store lock has been released.
pub fn persist_settings() {
    let bytes = encode_settings(&settings::snapshot());
    if let Err(error) = BACKEND.lock().write_file(SETTINGS_FILE, &bytes) {
        println!("[warn] storage: could not persist settings ({:?})", error);
    }
}

/// Repopulate RAM from the selected backend. Invalid individual records are
/// reported and skipped; one bad note must not hide all the others.
pub fn restore() {
    let mut note_files: Vec<(u32, String)> = BACKEND
        .lock()
        .list()
        .into_iter()
        .filter_map(|name| {
            name.strip_prefix(NOTE_PREFIX)
                .and_then(|id| id.parse::<u32>().ok())
                .map(|id| (id, name))
        })
        .collect();
    note_files.sort_by_key(|(id, _)| *id);

    notes_store::clear_memory();
    for (id, name) in note_files {
        match BACKEND.lock().read(&name) {
            Ok(bytes) => match core::str::from_utf8(&bytes) {
                Ok(text) => {
                    if let Err(error) = notes_store::restore_note(id, text) {
                        println!("[warn] storage: could not restore {} ({:?})", name, error);
                    }
                }
                Err(_) => println!("[warn] storage: {} is not UTF-8; skipped", name),
            },
            Err(error) => println!("[warn] storage: could not read {} ({:?})", name, error),
        }
    }

    match BACKEND.lock().read(SETTINGS_FILE) {
        Ok(bytes) => match decode_settings(&bytes) {
            Ok(snapshot) => settings::restore(snapshot),
            Err(error) => println!("[warn] storage: invalid settings file ({:?}); defaults kept", error),
        },
        Err(Error::NotFound) => {}
        Err(error) => println!("[warn] storage: could not read settings ({:?})", error),
    }
}

/// Drop and remount the same physical device without clearing its sectors.
/// This is the explicit reboot simulation used by the persistence ktests.
pub fn remount() -> Result<(), Error> {
    let old = core::mem::replace(&mut *BACKEND.lock(), Backend::Memory(MemoryVfs::new()));
    match old {
        Backend::Memory(vfs) => {
            *BACKEND.lock() = Backend::Memory(vfs);
            Ok(())
        }
        Backend::Fusion { fs, virtio } => {
            let disk = fs.unmount();
            match FusionFs::mount(disk) {
                Ok(fs) => {
                    *BACKEND.lock() = Backend::Fusion { fs, virtio };
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }
}

/// Restores the boot-selected backend when an isolated RamDisk test ends.
/// Without this guard, the test suite would leave interactive `run-fb` on a
/// volatile test disk even though its real VirtIO device worked correctly.
pub struct TestBackendGuard {
    previous: Option<Backend>,
}

impl Drop for TestBackendGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            *BACKEND.lock() = previous;
        }
    }
}

/// Install a fresh RamDisk for an end-to-end remount ktest and retain the
/// previous backend for automatic restoration. The new disk is explicitly
/// marked non-VirtIO so it cannot trigger the hardware-only integration test.
pub fn install_test_ramdisk(blocks: usize) -> Result<TestBackendGuard, Error> {
    let fs = FusionFs::format(Box::new(RamDisk::new(blocks)) as Box<dyn BlockDevice>)?;
    let isolated = Backend::Fusion { fs, virtio: false };
    let previous = core::mem::replace(&mut *BACKEND.lock(), isolated);
    Ok(TestBackendGuard { previous: Some(previous) })
}

