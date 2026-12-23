use anyhow::{Context, Result, bail};
use chrono::Local;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;
use zip::write::SimpleFileOptions;

pub fn create(paths: &[PathBuf], max_bytes: u64) -> Result<Vec<u8>> {
    if paths.is_empty() {
        bail!("no clipboard files found");
    }
    let mut output = Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut output);
    let mut names = HashSet::new();
    let mut total = 0u64;
    let mut entries = 0usize;
    for value in paths {
        reject_link(value)?;
        let path = value
            .canonicalize()
            .context("cannot resolve clipboard file")?;
        let requested = path.file_name().and_then(|n| n.to_str()).unwrap_or("item");
        let root = unique_name(requested, &mut names);
        add_path(&mut zip, &path, &root, &mut total, &mut entries, max_bytes)?;
    }
    if entries == 0 {
        bail!("clipboard files no longer exist");
    }
    zip.finish()?;
    let data = output.into_inner();
    if data.len() as u64 > max_bytes {
        bail!("compressed clipboard files exceed the transfer limit");
    }
    Ok(data)
}

fn add_path<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    path: &Path,
    name: &str,
    total: &mut u64,
    entries: &mut usize,
    max_bytes: u64,
) -> Result<()> {
    reject_link(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        zip.add_directory(format!("{}/", zip_name(name)), SimpleFileOptions::default())?;
        *entries += 1;
        for child in fs::read_dir(path).context("cannot list clipboard folder")? {
            let child = child?.path();
            let child_name = format!("{}/{}", name, child.file_name().unwrap().to_string_lossy());
            add_path(zip, &child, &child_name, total, entries, max_bytes)?;
        }
    } else if metadata.is_file() {
        *total = total
            .checked_add(metadata.len())
            .context("clipboard size overflow")?;
        if *total > max_bytes {
            bail!("clipboard files exceed the transfer limit");
        }
        zip.start_file(
            zip_name(name),
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )?;
        let mut input = File::open(path).context("cannot open clipboard file")?;
        std::io::copy(&mut input, zip)?;
        *entries += 1;
    } else {
        bail!("unsupported clipboard file type: {}", path.display());
    }
    Ok(())
}

pub fn extract(data: &[u8], destination_root: &Path, max_bytes: u64) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(destination_root)?;
    let transfer = destination_root.join(format!(
        "{}-{}",
        Local::now().format("%Y%m%d-%H%M%S"),
        &Uuid::new_v4().simple().to_string()[..8]
    ));
    fs::create_dir(&transfer)?;
    let result = extract_into(data, &transfer, max_bytes);
    if result.is_err() {
        let _ = fs::remove_dir_all(&transfer);
    }
    result
}

fn extract_into(data: &[u8], transfer: &Path, max_bytes: u64) -> Result<Vec<PathBuf>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(data))?;
    let mut roots = HashSet::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        total = total
            .checked_add(entry.size())
            .context("archive size overflow")?;
        if total > max_bytes {
            bail!("extracted clipboard files exceed the transfer limit");
        }
        let enclosed = entry
            .enclosed_name()
            .context("clipboard archive contains an unsafe path")?;
        if enclosed.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            bail!("clipboard archive contains an unsafe path");
        }
        let first = enclosed
            .components()
            .next()
            .context("empty archive path")?
            .as_os_str()
            .to_owned();
        roots.insert(transfer.join(first));
        let target = transfer.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 == 0o120000
        {
            bail!("clipboard archive contains a symbolic link");
        }
        if let Some(parent) = target.parent() {
            ensure_no_links(transfer, parent)?;
            fs::create_dir_all(parent)?;
        }
        if target.exists() {
            bail!("clipboard archive contains duplicate paths");
        }
        let mut output = File::create(&target)?;
        let copied = std::io::copy(&mut entry.take(max_bytes + 1), &mut output)?;
        if copied > max_bytes {
            bail!("archive entry exceeds the transfer limit");
        }
    }
    let mut roots: Vec<_> = roots.into_iter().collect();
    roots.sort();
    Ok(roots)
}

fn ensure_no_links(root: &Path, path: &Path) -> Result<()> {
    let relative = path.strip_prefix(root)?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        if let Ok(metadata) = fs::symlink_metadata(&current)
            && metadata.file_type().is_symlink()
        {
            bail!("archive destination contains a symbolic link");
        }
    }
    Ok(())
}

fn reject_link(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        bail!("clipboard links are not supported");
    }
    Ok(())
}

fn zip_name(name: &str) -> String {
    name.replace('\\', "/")
}

fn unique_name(requested: &str, used: &mut HashSet<String>) -> String {
    let requested = if requested.trim().is_empty() {
        "item"
    } else {
        requested
    };
    if used.insert(requested.to_lowercase()) {
        return requested.into();
    }
    let path = Path::new(requested);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("item");
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();
    for number in 2.. {
        let candidate = format!("{stem} ({number}){ext}");
        if used.insert(candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trips_nested_and_empty_directories() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir_all(source.join("empty")).unwrap();
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("nested/hello.txt"), "hello").unwrap();
        let data = create(&[source], 1_000_000).unwrap();
        let roots = extract(&data, &temp.path().join("received"), 1_000_000).unwrap();
        assert_eq!(
            fs::read_to_string(roots[0].join("nested/hello.txt")).unwrap(),
            "hello"
        );
        assert!(roots[0].join("empty").is_dir());
    }
    #[cfg(unix)]
    #[test]
    fn rejects_top_level_symlink_before_resolution() {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("link");
        fs::write(temp.path().join("source"), "private").unwrap();
        std::os::unix::fs::symlink("source", &link).unwrap();
        assert!(
            create(&[link], 1000)
                .unwrap_err()
                .to_string()
                .contains("links")
        );
    }

    #[test]
    fn rejects_traversal() {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut bytes);
            zip.start_file("../escape", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"x").unwrap();
            zip.finish().unwrap();
        }
        let temp = tempfile::tempdir().unwrap();
        assert!(extract(bytes.get_ref(), temp.path(), 1000).is_err());
    }
}
