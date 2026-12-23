use crate::archive;
use crate::config::ClipboardConfig;
use anyhow::{Context, Result, bail};
use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::selftest;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardContentType {
    Text,
    Png,
    Files,
}

impl ClipboardContentType {
    pub fn parse(value: &str) -> Result<Self> {
        match value.to_ascii_lowercase().as_str() {
            "text" => Ok(Self::Text),
            "png" => Ok(Self::Png),
            "files" => Ok(Self::Files),
            _ => bail!("unsupported clipboard content type {value}"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardContent {
    pub kind: ClipboardContentType,
    pub name: String,
    pub data: Vec<u8>,
}

impl ClipboardContent {
    pub fn text(value: &str) -> Self {
        Self {
            kind: ClipboardContentType::Text,
            name: "text".into(),
            data: value.as_bytes().to_vec(),
        }
    }
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            ClipboardContentType::Text => "Text",
            ClipboardContentType::Png => "Png",
            ClipboardContentType::Files => "Files",
        }
    }
}

#[derive(Debug)]
pub struct FileAccessDenied;
impl std::fmt::Display for FileAccessDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("clipboard source access denied")
    }
}

fn file_content(files: &[PathBuf], max_bytes: u64) -> Result<Option<ClipboardContent>> {
    if files.is_empty() {
        return Ok(None);
    }
    let data = match archive::create(files, max_bytes) {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|err| err.kind() == std::io::ErrorKind::PermissionDenied) =>
        {
            return Err(e.context(FileAccessDenied));
        }
        result => result.context("cannot pack clipboard files")?,
    };
    let name = if files.len() == 1 {
        files[0]
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        format!("{} items", files.len())
    };
    Ok(Some(ClipboardContent {
        kind: ClipboardContentType::Files,
        name,
        data,
    }))
}

#[cfg(target_os = "macos")]
pub fn choose_files(target: &str, max_bytes: u64) -> Result<Option<ClipboardContent>> {
    macos::read_files(Some(target), max_bytes)
}

pub fn read(max_bytes: u64) -> Result<Option<ClipboardContent>> {
    #[cfg(target_os = "macos")]
    let content = macos::read_files(None, max_bytes)?;
    #[cfg(not(target_os = "macos"))]
    let content = file_content(&platform::get_files()?, max_bytes)?;
    if content.is_some() {
        return Ok(content);
    }
    if let Some(data) = platform::get_png()? {
        if data.len() as u64 > max_bytes {
            bail!("clipboard image exceeds the transfer limit");
        }
        return Ok(Some(ClipboardContent {
            kind: ClipboardContentType::Png,
            name: "clipboard.png".into(),
            data,
        }));
    }
    Ok(platform::get_text()?
        .filter(|text| !text.is_empty())
        .map(|text| ClipboardContent::text(&text)))
}

pub fn write(content: &ClipboardContent, config: &ClipboardConfig, max_bytes: u64) -> Result<()> {
    match content.kind {
        ClipboardContentType::Text => platform::set_text(std::str::from_utf8(&content.data)?),
        ClipboardContentType::Png => platform::set_png(&content.data),
        ClipboardContentType::Files => {
            let root = config.received_files_directory.clone().unwrap_or_else(|| {
                dirs::download_dir()
                    .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
                    .join("LogiFlowLite")
            });
            let paths = archive::extract(&content.data, &root, max_bytes)
                .context("cannot extract received files")?;
            if paths.is_empty() {
                bail!("clipboard archive did not contain any files");
            }
            platform::set_files(&paths).context("cannot write file URLs to clipboard")
        }
    }
}

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use anyhow::{Context, Result, bail};
    use std::path::PathBuf;
    pub fn get_files() -> Result<Vec<PathBuf>> {
        bail!("unsupported platform")
    }
    pub fn get_png() -> Result<Option<Vec<u8>>> {
        bail!("unsupported platform")
    }
    pub fn get_text() -> Result<Option<String>> {
        bail!("unsupported platform")
    }
    pub fn set_files(_: &[PathBuf]) -> Result<()> {
        bail!("unsupported platform")
    }
    pub fn set_png(_: &[u8]) -> Result<()> {
        bail!("unsupported platform")
    }
    pub fn set_text(_: &str) -> Result<()> {
        bail!("unsupported platform")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_and_size_errors_do_not_request_access() {
        assert!(file_content(&[], 100).unwrap().is_none());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        std::fs::write(&path, "hello").unwrap();
        let err = file_content(&[path], 1).unwrap_err();
        assert!(!err.is::<FileAccessDenied>());
        assert!(format!("{err:#}").contains("transfer limit"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn denied_source_prompts_for_access() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        std::fs::write(&path, "hello").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            file_content(&[path], 1000)
                .unwrap_err()
                .is::<FileAccessDenied>()
        );
    }
}
