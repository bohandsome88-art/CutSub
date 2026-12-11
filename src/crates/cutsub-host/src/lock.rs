// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! One process at a time on a project folder: the window, `cutsub --mcp`,
//! `cutsub-cli`, a second window.
//!
//! Two processes editing one folder each save their own document over the
//! other's, and the last save wins whatever it lost. So a process that
//! opens a project takes `cutsub.lock` in its folder: a file it holds an
//! exclusive operating-system lock on (`flock` on Unix, through
//! [`std::fs::File::try_lock`]; `LockFileEx` on Windows), with its process
//! id, its role and when it started written inside for whoever is refused.
//!
//! Windows enforces a lock on the bytes it covers - nobody else can read
//! them - so there the lock is one byte far past the words, not the whole
//! file, and the words stay readable to the process that is refused.
//!
//! The lock is the operating system's, not the file's: it lives exactly
//! as long as the process's handle, so a process that crashes or is killed
//! lets go with it, and the file it leaves behind is taken over by the
//! next opener without anybody deciding whether its pid is still running -
//! a question a reused pid answers wrongly. The words in the file are only
//! what a refusal says.
//!
//! Within one process the window and the API it serves share
//! `cutsub_api::OpenProjects`, which holds one of these per folder; this
//! is the line between processes.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The lock shared by CutSub's window, API, and headless processes.
pub const FILE: &str = "cutsub.lock";

/// How many times an open races a holder that is letting go - the file
/// removed between this process opening it and locking it - before it
/// gives up.
const ATTEMPTS: usize = 4;

/// A project folder held by this process; let go when dropped.
#[derive(Debug)]
pub struct ProjectLock {
    file: Option<File>,
    path: PathBuf,
}

/// Who holds a folder, as the lock file says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    /// The holding process, when the file names one.
    pub pid: Option<u32>,
    /// What it is: "window", "api", or empty when the file does not say.
    pub role: String,
}

/// Why a folder could not be taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockError {
    /// Another process holds it.
    Held(Owner),
    /// The lock file could not be made or locked: a folder that cannot be
    /// written, a file system without locks.
    Io(String),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Held(owner) => match owner.pid {
                Some(pid) => write!(f, "open in another CutSub (process {pid})"),
                None => f.write_str("open in another CutSub"),
            },
            LockError::Io(why) => f.write_str(why),
        }
    }
}

impl ProjectLock {
    /// Takes `folder` for this process, as `role`. Refused with the owner
    /// when another live process holds it; a lock file left by a process
    /// that is gone is taken over.
    pub fn acquire(folder: &Path, role: &str) -> Result<ProjectLock, LockError> {
        let path = folder.join(FILE);
        let could_not =
            |error: &dyn std::fmt::Display| LockError::Io(format!("{}: {error}", path.display()));
        for attempt in 1..=ATTEMPTS {
            let opened = open_lock_file(&path);
            let mut file = match opened {
                Ok(file) => file,
                // On Windows a file being removed cannot be opened until
                // its last handle closes, which is a moment away.
                Err(error)
                    if error.kind() == std::io::ErrorKind::PermissionDenied
                        && attempt < ATTEMPTS =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
                Err(error) => return Err(could_not(&error)),
            };
            match try_lock(&file, true) {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Err(LockError::Held(owner_in(&mut file))),
                Err(TryLockError::Error(error)) => return Err(could_not(&error)),
            }
            // A holder letting go removes the file after its last write; a
            // lock taken on the file it removed guards nothing. Locked, the
            // path must still be this file, or the open starts over.
            if !same_file(&file, &path) {
                continue;
            }
            let started = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_millis())
                .unwrap_or(0);
            let text = format!("{}\n{role}\n{started}\n", std::process::id());
            file.set_len(0)
                .and_then(|()| file.seek(SeekFrom::Start(0)).map(|_| ()))
                .and_then(|()| file.write_all(text.as_bytes()))
                .and_then(|()| file.flush())
                .map_err(|error| could_not(&error))?;
            return Ok(ProjectLock {
                file: Some(file),
                path,
            });
        }
        Err(could_not(
            &"another process kept taking and letting go of it",
        ))
    }

    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Who holds `folder`, if a live process does: the owner its lock file
    /// names. `None` when nobody does, or when this process does.
    pub fn holder(folder: &Path) -> Option<Owner> {
        let path = folder.join(FILE);
        let mut file = File::open(&path).ok()?;
        match try_lock(&file, false) {
            Ok(()) => None,
            Err(TryLockError::WouldBlock) => {
                let owner = owner_in(&mut file);
                (owner.pid != Some(std::process::id())).then_some(owner)
            }
            Err(TryLockError::Error(_)) => None,
        }
    }
}

impl Drop for ProjectLock {
    /// The file goes first, then the lock with the handle: a process that
    /// opened the file in between finds it gone once it has the lock, and
    /// starts over on a new one.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        if let Some(file) = self.file.take() {
            unlock(&file);
        }
    }
}

/// Opens the lock itself, never a link to a file somebody else owns.
fn open_lock_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("the lock must be a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() > 1 {
            return Err(std::io::Error::other("refusing a hard-linked lock file"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(std::io::Error::other("refusing a reparse-point lock file"));
        }
        // SAFETY: the live file owns the handle, and the call fills this structure.
        let information = unsafe {
            let mut information: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(file.as_raw_handle(), &mut information) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            information
        };
        if information.nNumberOfLinks > 1 {
            return Err(std::io::Error::other("refusing a hard-linked lock file"));
        }
    }
    Ok(file)
}

/// Locks `file` without waiting: exclusively, or shared with other readers.
#[cfg(not(windows))]
fn try_lock(file: &File, exclusive: bool) -> Result<(), TryLockError> {
    if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    }
}

#[cfg(not(windows))]
fn unlock(file: &File) {
    let _ = file.unlock();
}

/// The byte a Windows lock covers: past anything the file will ever hold,
/// so the words before it stay readable.
#[cfg(windows)]
const LOCKED_BYTE: u32 = u32::MAX;

/// Locks `file` without waiting: exclusively, or shared with other readers.
#[cfg(windows)]
fn try_lock(file: &File, exclusive: bool) -> Result<(), TryLockError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_LOCK_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    let mut flags = LOCKFILE_FAIL_IMMEDIATELY;
    if exclusive {
        flags |= LOCKFILE_EXCLUSIVE_LOCK;
    }
    // SAFETY: the handle is `file`'s and open for as long as the call; the
    // OVERLAPPED is zeroed apart from the offset, as LockFileEx wants.
    let locked = unsafe {
        let mut at: windows_sys::Win32::System::IO::OVERLAPPED = std::mem::zeroed();
        at.Anonymous.Anonymous.Offset = LOCKED_BYTE;
        LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut at)
    };
    if locked != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(code) if code == ERROR_LOCK_VIOLATION as i32 || code == ERROR_IO_PENDING as i32 => {
            Err(TryLockError::WouldBlock)
        }
        _ => Err(TryLockError::Error(error)),
    }
}

#[cfg(windows)]
fn unlock(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
    // SAFETY: as for the lock.
    unsafe {
        let mut at: windows_sys::Win32::System::IO::OVERLAPPED = std::mem::zeroed();
        at.Anonymous.Anonymous.Offset = LOCKED_BYTE;
        UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut at);
    }
}

/// The owner a lock file names.
fn owner_in(file: &mut File) -> Owner {
    let mut text = String::new();
    let _ = file.seek(SeekFrom::Start(0));
    let _ = file.read_to_string(&mut text);
    let mut lines = text.lines();
    Owner {
        pid: lines.next().and_then(|line| line.trim().parse().ok()),
        role: lines.next().unwrap_or_default().trim().to_owned(),
    }
}

/// Whether `path` is still the file `file` has open.
#[cfg(unix)]
fn same_file(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (file.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(held), Ok(named)) => held.dev() == named.dev() && held.ino() == named.ino(),
        _ => false,
    }
}

/// Whether `path` is still the file `file` has open. On Windows a file
/// another process is removing cannot be opened at all until it is gone,
/// so a file that opened and locked is the one at the path.
#[cfg(not(unix))]
fn same_file(_file: &File, path: &Path) -> bool {
    path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn link_file(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(target, link);
        match linked {
            Ok(()) => true,
            Err(error)
                if error.raw_os_error() == Some(1314)
                    || matches!(
                        error.kind(),
                        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported
                    ) =>
            {
                eprintln!("skipping symlink test: {error}");
                false
            }
            Err(error) => panic!("create symlink: {error}"),
        }
    }

    #[test]
    fn acquiring_a_lock_refuses_a_hard_link_without_changing_its_target() {
        let scratch = tempfile::tempdir().expect("scratch");
        let project = scratch.path().join("project");
        std::fs::create_dir(&project).expect("project folder");
        let target = scratch.path().join("outside.txt");
        std::fs::write(&target, b"keep me").expect("outside file");
        std::fs::hard_link(&target, project.join(FILE)).expect("hard-linked lock file");

        let result = ProjectLock::acquire(&project, "api");
        assert_eq!(std::fs::read(&target).expect("outside file"), b"keep me");
        assert!(result.is_err(), "a hard link is not a project lock");
    }

    #[test]
    fn acquiring_a_lock_refuses_a_symlink_without_changing_its_target() {
        let scratch = tempfile::tempdir().expect("scratch");
        let project = scratch.path().join("project");
        std::fs::create_dir(&project).expect("project folder");
        let target = scratch.path().join("outside.txt");
        std::fs::write(&target, b"keep me").expect("outside file");
        if !link_file(&target, &project.join(FILE)) {
            return;
        }

        let result = ProjectLock::acquire(&project, "api");
        assert_eq!(std::fs::read(&target).expect("outside file"), b"keep me");
        assert!(result.is_err(), "a symlink is not a project lock");
    }

    #[test]
    fn acquiring_a_lock_refuses_a_dangling_symlink_without_creating_its_target() {
        let scratch = tempfile::tempdir().expect("scratch");
        let project = scratch.path().join("project");
        std::fs::create_dir(&project).expect("project folder");
        let target = scratch.path().join("missing.txt");
        if !link_file(&target, &project.join(FILE)) {
            return;
        }

        let result = ProjectLock::acquire(&project, "api");
        assert!(
            !target.exists(),
            "a dangling lock link must not create a file"
        );
        assert!(result.is_err(), "a dangling symlink is not a project lock");
    }

    #[test]
    fn a_foreign_lock_does_not_hold_a_cutsub_project() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut legacy = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(scratch.path().join("concat.lock"))
            .expect("the legacy lock file");
        legacy.write_all(b"999999\nwindow\n0\n").expect("owner");
        legacy.flush().expect("flushed");
        try_lock(&legacy, true).expect("Concat holds the project");
        let lock = ProjectLock::acquire(scratch.path(), "api")
            .expect("CutSub takes its own lock independently");
        assert_eq!(lock.path(), scratch.path().join("cutsub.lock"));
        assert_eq!(ProjectLock::holder(scratch.path()), None);
        assert_eq!(
            std::fs::read(scratch.path().join("concat.lock")).expect("foreign lock unchanged"),
            b"999999\nwindow\n0\n"
        );
        drop(lock);
        assert!(scratch.path().join("concat.lock").is_file());
        unlock(&legacy);
        drop(legacy);
    }

    #[test]
    fn a_lock_is_taken_named_and_given_back() {
        let scratch = tempfile::tempdir().expect("scratch");
        let lock = ProjectLock::acquire(scratch.path(), "window").expect("taken");
        let text = std::fs::read_to_string(lock.path()).expect("written");
        assert!(text.starts_with(&format!("{}\nwindow\n", std::process::id())));
        assert_eq!(
            ProjectLock::holder(scratch.path()),
            None,
            "ours is not another's"
        );
        drop(lock);
        assert!(!scratch.path().join(FILE).exists(), "the file goes with it");
        let again = ProjectLock::acquire(scratch.path(), "api").expect("free again");
        drop(again);
    }

    #[test]
    fn a_file_left_by_a_process_that_died_is_taken_over() {
        let scratch = tempfile::tempdir().expect("scratch");
        // A crash leaves the file and its words, and no lock.
        std::fs::write(scratch.path().join(FILE), "999999\nwindow\n0\n").expect("written");
        assert_eq!(ProjectLock::holder(scratch.path()), None);
        let lock = ProjectLock::acquire(scratch.path(), "api").expect("taken over");
        let text = std::fs::read_to_string(lock.path()).expect("rewritten");
        assert!(text.contains("\napi\n"), "{text}");
    }

    /// Another process holds the folder: this test's own binary, run as a
    /// child that takes the lock and waits for its input to close.
    #[test]
    fn a_second_process_is_refused_and_told_who_holds_it() {
        if let Ok(folder) = std::env::var("CUTSUB_LOCK_CHILD") {
            let _lock = ProjectLock::acquire(Path::new(&folder), "window").expect("child takes it");
            println!("held");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            return;
        }
        let scratch = tempfile::tempdir().expect("scratch");
        let mut child = Command::new(std::env::current_exe().expect("this test"))
            .args([
                "--exact",
                "lock::tests::a_second_process_is_refused_and_told_who_holds_it",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("CUTSUB_LOCK_CHILD", scratch.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("a child");
        let mut out = std::io::BufReader::new(child.stdout.take().expect("stdout"));
        let mut line = String::new();
        loop {
            line.clear();
            let read = std::io::BufRead::read_line(&mut out, &mut line).expect("reads");
            assert!(read > 0, "the child never held it");
            // The harness prints the test's name on the same line first.
            if line.trim_end().ends_with("held") {
                break;
            }
        }
        let refused = ProjectLock::acquire(scratch.path(), "api").expect_err("held elsewhere");
        let owner = Owner {
            pid: Some(child.id()),
            role: "window".to_owned(),
        };
        assert_eq!(refused, LockError::Held(owner.clone()));
        assert_eq!(ProjectLock::holder(scratch.path()), Some(owner));
        // The child goes - as a crash would - and the folder is free.
        let _ = child.kill();
        let _ = child.wait();
        let lock = ProjectLock::acquire(scratch.path(), "api").expect("free once it is gone");
        drop(lock);
    }
}
