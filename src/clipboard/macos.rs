use anyhow::{Context, Result, bail};
use std::ffi::{CStr, CString, c_char, c_void};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::Builder;

unsafe extern "C" {
    fn LFLClipboard(operation: *const c_char, path: *const c_char) -> i32;
    fn LFLFiles(target: *const c_char, json: *mut *const c_char) -> *mut c_void;
    fn LFLReleaseFiles(handle: *mut c_void);
}

struct FileAccess(*mut c_void);

impl Drop for FileAccess {
    fn drop(&mut self) {
        unsafe { LFLReleaseFiles(self.0) };
    }
}

pub fn read_files(target: Option<&str>, max_bytes: u64) -> Result<Option<super::ClipboardContent>> {
    let target = target.map(CString::new).transpose()?;
    let mut json = std::ptr::null();
    let handle = unsafe {
        LFLFiles(
            target.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            &mut json,
        )
    };
    if handle.is_null() {
        bail!("cannot obtain native file URLs");
    }
    // The handle owns the JSON buffer and file access until archiving finishes.
    let _access = FileAccess(handle);
    let paths: Vec<PathBuf> = serde_json::from_slice(unsafe { CStr::from_ptr(json) }.to_bytes())?;
    super::file_content(&paths, max_bytes)
}

pub fn get_png() -> Result<Option<Vec<u8>>> {
    let file = Builder::new().suffix(".png").tempfile()?;
    let code = helper("png-get", file.path())?;
    Ok(if code == 3 {
        None
    } else {
        Some(fs::read(file.path())?)
    })
}

pub fn get_text() -> Result<Option<String>> {
    let output = Command::new("/usr/bin/pbpaste")
        .env("LC_ALL", "en_US.UTF-8")
        .output()?;
    if !output.status.success() {
        bail!(
            "pbpaste failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(Some(String::from_utf8(output.stdout)?))
}

pub fn set_files(paths: &[PathBuf]) -> Result<()> {
    let mut file = Builder::new().suffix(".json").tempfile()?;
    serde_json::to_writer(&mut file, paths)?;
    file.flush()?;
    helper("files-set", file.path())?;
    Ok(())
}

pub fn set_png(png: &[u8]) -> Result<()> {
    let mut file = Builder::new().suffix(".png").tempfile()?;
    file.write_all(png)?;
    file.flush()?;
    helper("png-set", file.path())?;
    Ok(())
}

pub fn set_text(text: &str) -> Result<()> {
    let mut child = Command::new("/usr/bin/pbcopy")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .context("pbcopy stdin is unavailable")?
        .write_all(text.as_bytes())?;
    if !child.wait()?.success() {
        bail!("pbcopy failed");
    }
    Ok(())
}

fn helper(operation: &str, path: &Path) -> Result<i32> {
    let command = CString::new(operation)?;
    let file = CString::new(path.as_os_str().as_encoded_bytes())?;
    let code = unsafe { LFLClipboard(command.as_ptr(), file.as_ptr()) };
    if code != 0 && !(operation == "png-get" && code == 3) {
        bail!("macOS clipboard {operation} failed ({code})");
    }
    Ok(code)
}

pub fn selftest() -> Result<()> {
    let mut file = Builder::new()
        .prefix("测试 file ")
        .suffix(".png")
        .tempfile()?;
    image::RgbaImage::new(1, 1).write_to(&mut file, image::ImageFormat::Png)?;
    helper("selftest", file.path())?;
    Ok(())
}
