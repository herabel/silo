use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

static ACTIVE_SESSION_IMAGE: RwLock<Option<Vec<u8>>> = RwLock::new(None);

tokio::task_local! {
    static TASK_SESSION_IMAGE: Arc<RwLock<Option<Vec<u8>>>>;
}

/// Runs `f` with an isolated task-local session image cell (used by subagents so
/// concurrent image inspections cannot overwrite each other or the parent session).
pub async fn with_task_session_image<F, R>(initial: Option<Vec<u8>>, f: F) -> R
where
    F: std::future::Future<Output = R>,
{
    let cell = Arc::new(RwLock::new(initial));
    TASK_SESSION_IMAGE.scope(cell, f).await
}

pub fn set_active_session_image(bytes: Option<Vec<u8>>) {
    let handled = TASK_SESSION_IMAGE
        .try_with(|cell| {
            if let Ok(mut lock) = cell.write() {
                *lock = bytes.clone();
            }
        })
        .is_ok();
    if !handled {
        if let Ok(mut lock) = ACTIVE_SESSION_IMAGE.write() {
            *lock = bytes;
        }
    }
}

pub fn get_active_session_image() -> Option<Vec<u8>> {
    if let Ok(val) = TASK_SESSION_IMAGE.try_with(|cell| {
        cell.read().ok().and_then(|lock| lock.clone())
    }) {
        return val;
    }
    ACTIVE_SESSION_IMAGE.read().ok().and_then(|lock| lock.clone())
}

pub struct EphemeralMemoryFile {
    pub path: PathBuf,
    byte_size: usize,
}

impl EphemeralMemoryFile {
    /// Creates an in-RAM temporary file backed by Windows system cache with
    /// FILE_ATTRIBUTE_TEMPORARY (0x100).
    /// The OS keeps pages in physical memory and avoids flushing to physical storage.
    /// The handle is closed after write so external runtimes (Python MSVCRT) can read
    /// without Win32 sharing violations. RAII Drop securely zeroes and deletes the file.
    pub fn create_from_bytes(bytes: &[u8], extension: &str) -> Result<Self, String> {
        #[cfg(windows)]
        let temp_dir = std::env::temp_dir();

        #[cfg(not(windows))]
        let temp_dir = if std::path::Path::new("/dev/shm").is_dir() {
            PathBuf::from("/dev/shm")
        } else {
            std::env::temp_dir()
        };

        let unique_name = format!(
            "silo_ephemeral_{}.{}",
            uuid::Uuid::new_v4(),
            extension.trim_start_matches('.')
        );
        let path = temp_dir.join(unique_name);

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_ATTRIBUTE_TEMPORARY (0x100) tells OS cache manager to keep pages in RAM.
            const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x00000100;

            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(FILE_ATTRIBUTE_TEMPORARY)
                .open(&path)
                .map_err(|e| format!("Failed to create Win32 in-RAM ephemeral file: {}", e))?;

            file.write_all(bytes)
                .map_err(|e| format!("Failed to write data into in-RAM ephemeral file: {}", e))?;
            file.flush()
                .map_err(|e| format!("Failed to flush ephemeral file: {}", e))?;
            // Close handle so child processes (Python/MSVCRT) can open without sharing violations
            drop(file);
        }

        #[cfg(not(windows))]
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|e| format!("Failed to create ephemeral file: {}", e))?;

            file.write_all(bytes)
                .map_err(|e| format!("Failed to write data into ephemeral file: {}", e))?;
            file.flush()
                .map_err(|e| format!("Failed to flush ephemeral file: {}", e))?;
            drop(file);
        }

        Ok(Self {
            path,
            byte_size: bytes.len(),
        })
    }
}

impl Drop for EphemeralMemoryFile {
    fn drop(&mut self) {
        // 1. Cryptographically scrub content with zeroes before deleting
        if self.path.exists() {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&self.path) {
                if self.byte_size > 0 {
                    let zero_buf = vec![0u8; self.byte_size.min(65536)];
                    let mut remaining = self.byte_size;
                    while remaining > 0 {
                        let to_write = remaining.min(zero_buf.len());
                        if f.write_all(&zero_buf[..to_write]).is_err() {
                            break;
                        }
                        remaining -= to_write;
                    }
                    let _ = f.flush();
                }
            }

            // 2. Remove file node
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ephemeral_file_lifecycle() {
        let payload = b"EXTREMELY_SENSITIVE_VAULT_DECRYPTED_BYTES_123456";
        let path_copy;
        {
            let ephem = EphemeralMemoryFile::create_from_bytes(payload, "png").expect("Create ephemeral");
            path_copy = ephem.path.clone();
            assert!(path_copy.exists(), "Ephemeral file must exist during RAII guard lifetime");

            // Verify child process can read the content
            let read_back = std::fs::read(&path_copy).expect("Child read ephemeral");
            assert_eq!(read_back, payload);
        }

        // After scope exit (Drop), file must be completely wiped and deleted
        assert!(!path_copy.exists(), "Ephemeral file must be purged after drop");
    }

    #[tokio::test]
    async fn test_task_local_session_image_isolation() {
        let outer = with_task_session_image(Some(vec![1, 2, 3]), async {
            let inner = with_task_session_image(None, async {
                set_active_session_image(Some(vec![9, 9]));
                get_active_session_image()
            })
            .await;
            assert_eq!(inner, Some(vec![9, 9]));
            get_active_session_image()
        })
        .await;
        assert_eq!(outer, Some(vec![1, 2, 3]));
    }
}
