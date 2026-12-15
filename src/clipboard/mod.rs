use crate::archive;
use crate::config::ClipboardConfig;
use anyhow::{Result, bail};
use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;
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

pub fn read(max_bytes: u64) -> Result<Option<ClipboardContent>> {
    let files = platform::get_files()?;
    if !files.is_empty() {
        let data = archive::create(&files, max_bytes)?;
        let name = if files.len() == 1 {
            files[0]
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            format!("{} items", files.len())
        };
        return Ok(Some(ClipboardContent {
            kind: ClipboardContentType::Files,
            name,
            data,
        }));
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
            let paths = archive::extract(&content.data, &root, max_bytes)?;
            if paths.is_empty() {
                bail!("clipboard archive did not contain any files");
            }
            platform::set_files(&paths)
        }
    }
}

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use anyhow::{Result, bail};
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
