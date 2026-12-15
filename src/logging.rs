use chrono::Local;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const BACKUPS: usize = 3;

struct LogPaths {
    out: PathBuf,
    err: PathBuf,
}

static PATHS: OnceLock<LogPaths> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

pub fn configure(out: PathBuf, err: PathBuf) {
    let _ = PATHS.set(LogPaths { out, err });
}

pub fn info(message: impl AsRef<str>) {
    write(false, message.as_ref());
}

pub fn error(message: impl AsRef<str>) {
    write(true, message.as_ref());
}

fn write(is_error: bool, message: &str) {
    let line = format!("{} {}\n", Local::now().to_rfc3339(), message);
    if is_error {
        eprint!("{line}");
    } else {
        print!("{line}");
    }
    let Some(paths) = PATHS.get() else { return };
    let _guard = LOCK.lock().ok();
    let path = if is_error { &paths.err } else { &paths.out };
    if let Err(error) = append(path, line.as_bytes()) {
        eprintln!("logiflowlite: cannot write log {}: {error}", path.display());
    }
}

fn append(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.metadata().map(|m| m.len()).unwrap_or(0) + bytes.len() as u64 > MAX_LOG_BYTES {
        rotate(path)?;
    }
    let mut file = secure_append(path)?;
    file.write_all(bytes)?;
    file.flush()
}

fn rotate(path: &Path) -> std::io::Result<()> {
    for index in (1..=BACKUPS).rev() {
        let source = if index == 1 {
            path.to_path_buf()
        } else {
            numbered(path, index - 1)
        };
        let target = numbered(path, index);
        if source.exists() {
            let _ = fs::remove_file(&target);
            fs::rename(source, target)?;
        }
    }
    Ok(())
}

fn numbered(path: &Path, index: usize) -> PathBuf {
    PathBuf::from(format!("{}.{}", path.display(), index))
}

fn secure_append(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
