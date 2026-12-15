use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::Builder;

pub fn get_files() -> Result<Vec<PathBuf>> {
    let file = Builder::new().suffix(".json").tempfile()?;
    helper(
        &[
            "files-get",
            file.path().to_str().context("invalid temporary path")?,
        ],
        false,
    )?;
    Ok(serde_json::from_slice::<Vec<PathBuf>>(&fs::read(
        file.path(),
    )?)?)
}

pub fn get_png() -> Result<Option<Vec<u8>>> {
    let file = Builder::new().suffix(".png").tempfile()?;
    let code = helper(
        &[
            "png-get",
            file.path().to_str().context("invalid temporary path")?,
        ],
        true,
    )?;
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
    helper(
        &[
            "files-set",
            file.path().to_str().context("invalid temporary path")?,
        ],
        false,
    )?;
    Ok(())
}

pub fn set_png(png: &[u8]) -> Result<()> {
    let mut file = Builder::new().suffix(".png").tempfile()?;
    file.write_all(png)?;
    file.flush()?;
    helper(
        &[
            "png-set",
            file.path().to_str().context("invalid temporary path")?,
        ],
        false,
    )?;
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

fn helper(args: &[&str], allow_missing_png: bool) -> Result<i32> {
    let executable = std::env::current_exe()?;
    let path = executable
        .parent()
        .context("executable has no parent")?
        .join("logiflowlite-clipboard");
    let output = Command::new(&path)
        .args(args)
        .output()
        .with_context(|| format!("cannot start macOS clipboard helper {}", path.display()))?;
    let code = output.status.code().unwrap_or(-1);
    if code != 0 && !(allow_missing_png && code == 3) {
        bail!(
            "macOS clipboard helper failed ({code}): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(code)
}

#[allow(dead_code)]
fn _assert_path(_: &Path) {}
