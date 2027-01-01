//! Cross-process exclusive file lock for `~/.agy-cortext/`.
//!
//! Mirrors `openai/codex` `codex-rs/memories/write/src/workspace_lock.rs`:
//! the lock file lives *outside* `memory_root` (`<memory_root>.lock`) so git
//! baseline resets never unlink or replace the locked inode.

use crate::error::CoreError;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const RETRY_INTERVAL: Duration = Duration::from_millis(25);

/// Holds an exclusive OS advisory lock on the memory workspace until dropped.
pub struct MemoryWorkspaceLock {
    file: File,
}

impl Drop for MemoryWorkspaceLock {
    fn drop(&mut self) {
        // Explicitly unlock before closing so a concurrent `fork()`->`exec()` in another
        // thread cannot keep the open file description's `flock` alive past drop.
        let _ = self.file.unlock();
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut prefix: Option<OsString> = None;
    let mut has_root = false;
    let mut parts: Vec<OsString> = Vec::new();

    for comp in path.components() {
        match comp {
            Component::Prefix(p) => prefix = Some(p.as_os_str().to_os_string()),
            Component::RootDir => has_root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(last) = parts.last()
                    && last != ".."
                {
                    parts.pop();
                } else if !has_root {
                    parts.push(OsString::from(".."));
                }
            }
            Component::Normal(s) => parts.push(s.to_os_string()),
        }
    }

    let mut out = PathBuf::new();
    if let Some(p) = prefix {
        out.push(p);
    }
    if has_root {
        out.push(Component::RootDir.as_os_str());
    }
    for part in parts {
        out.push(part);
    }
    out
}

impl MemoryWorkspaceLock {
    /// Compute the sibling lock file path outside `memory_root`, normalizing `.`, `..`,
    /// and trailing path separators so equivalent paths always map to the same lock file.
    pub fn lock_path(memory_root: &Path) -> PathBuf {
        let mut normalized = normalize_lexical(memory_root);
        let needs_cwd = normalized.as_os_str().is_empty()
            || matches!(normalized.components().next_back(), Some(Component::ParentDir));
        if needs_cwd && let Ok(cwd) = std::env::current_dir() {
            normalized = normalize_lexical(&cwd.join(&normalized));
        }

        let base_name = normalized
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty() && s != "." && s != "..")
            .unwrap_or_else(|| "agy-cortext".to_string());
        let parent = normalized
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        parent.join(format!("{base_name}.lock"))
    }

    fn open_lock_file(memory_root: &Path) -> Result<(PathBuf, File), CoreError> {
        let lock_path = Self::lock_path(memory_root);
        if let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        if let Ok(meta) = fs::symlink_metadata(&lock_path) {
            if meta.file_type().is_symlink() {
                return Err(CoreError::InvalidPath(format!(
                    "refusing to use symlinked workspace lock file: {}",
                    lock_path.display()
                )));
            }
            if !meta.is_file() {
                return Err(CoreError::InvalidPath(format!(
                    "workspace lock path is not a regular file: {}",
                    lock_path.display()
                )));
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| CoreError::io(&lock_path, e))?;
        let post_meta = fs::symlink_metadata(&lock_path).map_err(|e| CoreError::io(&lock_path, e))?;
        if post_meta.file_type().is_symlink() || !post_meta.is_file() {
            return Err(CoreError::InvalidPath(format!(
                "refusing to use symlinked or non-regular workspace lock file: {}",
                lock_path.display()
            )));
        }
        Ok((lock_path, file))
    }

    /// Try to acquire the lock immediately without blocking.
    /// Returns [`CoreError::WorkspaceBusy`] if another process holds it.
    pub fn try_acquire(memory_root: &Path) -> Result<Self, CoreError> {
        let (lock_path, file) = Self::open_lock_file(memory_root)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(CoreError::WorkspaceBusy(format!(
                "lock {} is held by another consolidation or handbook mutation",
                lock_path.display()
            ))),
            Err(TryLockError::Error(err)) => Err(CoreError::io(&lock_path, err)),
        }
    }

    /// Opens the lock file once and retries `try_lock` every 25 ms until `timeout` elapses.
    pub fn acquire_with_timeout(memory_root: &Path, timeout: Duration) -> Result<Self, CoreError> {
        let (lock_path, file) = Self::open_lock_file(memory_root)?;
        let deadline = Instant::now().checked_add(timeout);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { file }),
                Err(TryLockError::WouldBlock) => {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        return Err(CoreError::WorkspaceBusy(format!(
                            "lock {} is held by another consolidation or handbook mutation",
                            lock_path.display()
                        )));
                    }
                    thread::sleep(RETRY_INTERVAL);
                }
                Err(TryLockError::Error(err)) => return Err(CoreError::io(&lock_path, err)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn lock_path_sits_outside_memory_root() {
        let p = Path::new("/home/alice/.agy-cortext");
        assert_eq!(
            MemoryWorkspaceLock::lock_path(p),
            Path::new("/home/alice/.agy-cortext.lock")
        );
    }

    #[test]
    fn mutual_exclusion_and_release_on_drop() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join(".agy-cortext");

        let lock1 = MemoryWorkspaceLock::try_acquire(&root).unwrap();
        let busy = MemoryWorkspaceLock::try_acquire(&root);
        assert!(matches!(busy, Err(CoreError::WorkspaceBusy(_))));

        let timeout_err =
            MemoryWorkspaceLock::acquire_with_timeout(&root, Duration::from_millis(60));
        assert!(matches!(timeout_err, Err(CoreError::WorkspaceBusy(_))));

        drop(lock1);
        let lock2 = MemoryWorkspaceLock::try_acquire(&root).unwrap();
        drop(lock2);
    }

    #[test]
    fn lock_path_normalizes_dot_and_parent() {
        let expected = MemoryWorkspaceLock::lock_path(Path::new("/home/alice/.agy-cortext"));
        assert_eq!(
            MemoryWorkspaceLock::lock_path(Path::new("/home/alice/.agy-cortext/")),
            expected
        );
        assert_eq!(
            MemoryWorkspaceLock::lock_path(Path::new("/home/alice/.agy-cortext/.")),
            expected
        );
        assert_eq!(
            MemoryWorkspaceLock::lock_path(Path::new("/home/alice/tmp/../.agy-cortext/.")),
            expected
        );

        // Symlinked lock file must be rejected.
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join(".agy-cortext");
        let outside = tmp.path().join("outside-target");
        let lock_file = MemoryWorkspaceLock::lock_path(&root);
        #[cfg(unix)]
        {
            fs::write(&outside, "secret").unwrap();
            std::os::unix::fs::symlink(&outside, &lock_file).unwrap();
        }
        #[cfg(windows)]
        {
            fs::write(&outside, "secret").unwrap();
            if std::os::windows::fs::symlink_file(&outside, &lock_file).is_err() {
                let outside_dir = tmp.path().join("outside-dir");
                fs::create_dir_all(&outside_dir).unwrap();
                let link_win = lock_file.to_string_lossy().replace('/', "\\");
                let target_win = outside_dir.to_string_lossy().replace('/', "\\");
                let status = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J", &link_win, &target_win])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .expect("mklink /J fallback");
                assert!(status.success(), "mklink /J failed");
            }
        }
        assert!(
            matches!(
                MemoryWorkspaceLock::try_acquire(&root),
                Err(CoreError::InvalidPath(_))
            ),
            "symlinked lock file must be rejected"
        );

        // `acquire_with_timeout` with `Duration::MAX` must not panic on Instant overflow.
        let clean_root = tmp.path().join("clean-root");
        let lock = MemoryWorkspaceLock::acquire_with_timeout(&clean_root, Duration::MAX).unwrap();
        drop(lock);
    }
}
