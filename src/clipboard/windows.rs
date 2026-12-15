use anyhow::{Context, Result, bail};
use image::{DynamicImage, ImageFormat, RgbaImage};
use std::ffi::c_void;
use std::io::Cursor;
use std::path::PathBuf;
use std::ptr;
use std::thread;
use std::time::Duration;

const CF_TEXT_UNICODE: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const GMEM_MOVEABLE_ZEROINIT: u32 = 0x42;

#[link(name = "user32")]
unsafe extern "system" {
    fn OpenClipboard(owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
    fn SetClipboardData(format: u32, memory: *mut c_void) -> *mut c_void;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalLock(memory: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(memory: *mut c_void) -> i32;
    fn GlobalFree(memory: *mut c_void) -> *mut c_void;
    fn GlobalSize(memory: *mut c_void) -> usize;
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn DragQueryFileW(drop: *mut c_void, file: u32, path: *mut u16, characters: u32) -> u32;
}

struct ClipboardGuard;
impl ClipboardGuard {
    fn open() -> Result<Self> {
        for attempt in 0..50 {
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(Self);
            }
            thread::sleep(Duration::from_millis((10 * (attempt + 1)).min(100)));
        }
        bail!("clipboard is busy: {}", std::io::Error::last_os_error())
    }
}
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

pub fn get_text() -> Result<Option<String>> {
    if !available(CF_TEXT_UNICODE) {
        return Ok(None);
    }
    let _guard = ClipboardGuard::open()?;
    let bytes = read_memory(CF_TEXT_UNICODE)?;
    let words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|v| *v != 0)
        .collect();
    Ok(Some(String::from_utf16(&words)?))
}

pub fn get_files() -> Result<Vec<PathBuf>> {
    if !available(CF_HDROP) {
        return Ok(Vec::new());
    }
    let _guard = ClipboardGuard::open()?;
    let handle = unsafe { GetClipboardData(CF_HDROP) };
    if handle.is_null() {
        bail!("GetClipboardData(CF_HDROP) failed");
    }
    let count = unsafe { DragQueryFileW(handle, u32::MAX, ptr::null_mut(), 0) };
    let mut result = Vec::with_capacity(count as usize);
    for index in 0..count {
        let length = unsafe { DragQueryFileW(handle, index, ptr::null_mut(), 0) };
        let mut buffer = vec![0u16; length as usize + 1];
        if unsafe { DragQueryFileW(handle, index, buffer.as_mut_ptr(), buffer.len() as u32) } == 0 {
            continue;
        }
        result.push(PathBuf::from(String::from_utf16(
            &buffer[..length as usize],
        )?));
    }
    Ok(result)
}

pub fn get_png() -> Result<Option<Vec<u8>>> {
    let png_format = png_format()?;
    if available(png_format) {
        let _guard = ClipboardGuard::open()?;
        return Ok(Some(read_memory_open(png_format)?));
    }
    let format = if available(CF_DIBV5) {
        CF_DIBV5
    } else if available(CF_DIB) {
        CF_DIB
    } else {
        return Ok(None);
    };
    let _guard = ClipboardGuard::open()?;
    let dib = read_memory_open(format)?;
    let image = decode_dib(&dib)?;
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image).write_to(&mut png, ImageFormat::Png)?;
    Ok(Some(png.into_inner()))
}

pub fn set_text(text: &str) -> Result<()> {
    let mut bytes = Vec::with_capacity((text.len() + 1) * 2);
    for word in text.encode_utf16().chain(Some(0)) {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    set_single(CF_TEXT_UNICODE, &bytes)
}

pub fn set_files(paths: &[PathBuf]) -> Result<()> {
    let mut bytes = vec![0u8; 20];
    bytes[0..4].copy_from_slice(&20u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&1u32.to_le_bytes());
    for path in paths {
        for word in path.as_os_str().encode_wide().chain(Some(0)) {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    set_single(CF_HDROP, &bytes)
}

pub fn set_png(png: &[u8]) -> Result<()> {
    let rgba = image::load_from_memory_with_format(png, ImageFormat::Png)?.to_rgba8();
    let dib = encode_dibv5(&rgba)?;
    let png_handle = allocate(png)?;
    let dib_handle = match allocate(&dib) {
        Ok(v) => v,
        Err(e) => {
            unsafe {
                GlobalFree(png_handle);
            }
            return Err(e);
        }
    };
    let png_format = png_format()?;
    let _guard = ClipboardGuard::open()?;
    if unsafe { EmptyClipboard() } == 0 {
        free2(png_handle, dib_handle);
        bail!("EmptyClipboard failed");
    }
    let png_set = unsafe { SetClipboardData(png_format, png_handle) };
    if png_set.is_null() {
        free2(png_handle, dib_handle);
        bail!("SetClipboardData(PNG) failed");
    }
    if unsafe { SetClipboardData(CF_DIBV5, dib_handle) }.is_null() {
        unsafe {
            GlobalFree(dib_handle);
        }
        bail!("SetClipboardData(CF_DIBV5) failed");
    }
    Ok(())
}

fn set_single(format: u32, data: &[u8]) -> Result<()> {
    let memory = allocate(data)?;
    let _guard = ClipboardGuard::open()?;
    if unsafe { EmptyClipboard() } == 0 || unsafe { SetClipboardData(format, memory) }.is_null() {
        unsafe {
            GlobalFree(memory);
        }
        bail!(
            "SetClipboardData failed: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

fn allocate(data: &[u8]) -> Result<*mut c_void> {
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE_ZEROINIT, data.len()) };
    if handle.is_null() {
        bail!("GlobalAlloc failed");
    }
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        unsafe {
            GlobalFree(handle);
        }
        bail!("GlobalLock failed");
    }
    unsafe {
        ptr::copy_nonoverlapping(data.as_ptr(), pointer.cast(), data.len());
        GlobalUnlock(handle);
    }
    Ok(handle)
}

fn read_memory(format: u32) -> Result<Vec<u8>> {
    let _guard = ClipboardGuard::open()?;
    read_memory_open(format)
}
fn read_memory_open(format: u32) -> Result<Vec<u8>> {
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        bail!("GetClipboardData failed for format {format}");
    }
    let size = unsafe { GlobalSize(handle) };
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        bail!("GlobalLock failed");
    }
    let data = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size).to_vec() };
    unsafe {
        GlobalUnlock(handle);
    }
    Ok(data)
}
fn available(format: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}
fn png_format() -> Result<u32> {
    let wide: Vec<u16> = "PNG".encode_utf16().chain(Some(0)).collect();
    let value = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    if value == 0 {
        bail!("RegisterClipboardFormatW(PNG) failed");
    }
    Ok(value)
}
fn free2(a: *mut c_void, b: *mut c_void) {
    unsafe {
        GlobalFree(a);
        GlobalFree(b);
    }
}

fn decode_dib(data: &[u8]) -> Result<RgbaImage> {
    if data.len() < 40 {
        bail!("DIB header is truncated");
    }
    let header = le_u32(data, 0)? as usize;
    let width = le_i32(data, 4)?;
    let height_raw = le_i32(data, 8)?;
    let bits = le_u16(data, 14)?;
    let compression = le_u32(data, 16)?;
    if width <= 0 || height_raw == 0 || !matches!(bits, 24 | 32) || !matches!(compression, 0 | 3) {
        bail!("unsupported Windows bitmap clipboard format");
    }
    let width = width as usize;
    let height = height_raw.unsigned_abs() as usize;
    let stride = (width * bits as usize).div_ceil(32) * 4;
    let pixel_offset = if header == 40 && compression == 3 {
        52
    } else {
        header
    };
    if pixel_offset
        .checked_add(stride * height)
        .context("DIB size overflow")?
        > data.len()
    {
        bail!("DIB pixels are truncated");
    }
    let mut output = RgbaImage::new(width as u32, height as u32);
    let mut any_alpha = false;
    for y in 0..height {
        let source_y = if height_raw > 0 { height - 1 - y } else { y };
        let row = pixel_offset + source_y * stride;
        for x in 0..width {
            let offset = row + x * (bits as usize / 8);
            let alpha = if bits == 32 { data[offset + 3] } else { 255 };
            any_alpha |= alpha != 0;
            output.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([data[offset + 2], data[offset + 1], data[offset], alpha]),
            );
        }
    }
    if bits == 32 && !any_alpha {
        for pixel in output.pixels_mut() {
            pixel.0[3] = 255;
        }
    }
    Ok(output)
}

fn encode_dibv5(image: &RgbaImage) -> Result<Vec<u8>> {
    let (width, height) = image.dimensions();
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|v| v.checked_mul(4))
        .context("image is too large")?;
    let mut dib = vec![0u8; 124 + pixel_bytes];
    put_u32(&mut dib, 0, 124);
    put_i32(&mut dib, 4, width as i32);
    put_i32(&mut dib, 8, -(height as i32));
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&32u16.to_le_bytes());
    put_u32(&mut dib, 16, 3);
    put_u32(&mut dib, 20, pixel_bytes as u32);
    put_u32(&mut dib, 40, 0x00ff0000);
    put_u32(&mut dib, 44, 0x0000ff00);
    put_u32(&mut dib, 48, 0x000000ff);
    put_u32(&mut dib, 52, 0xff000000);
    put_u32(&mut dib, 56, 0x73524742);
    for (index, pixel) in image.pixels().enumerate() {
        let offset = 124 + index * 4;
        dib[offset..offset + 4].copy_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    Ok(dib)
}
fn le_u16(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        data.get(offset..offset + 2)
            .context("truncated DIB")?
            .try_into()
            .unwrap(),
    ))
}
fn le_u32(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        data.get(offset..offset + 4)
            .context("truncated DIB")?
            .try_into()
            .unwrap(),
    ))
}
fn le_i32(data: &[u8], offset: usize) -> Result<i32> {
    Ok(i32::from_le_bytes(
        data.get(offset..offset + 4)
            .context("truncated DIB")?
            .try_into()
            .unwrap(),
    ))
}
fn put_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn put_i32(data: &mut [u8], offset: usize, value: i32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

use std::os::windows::ffi::OsStrExt;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dibv5_round_trip_preserves_rgba_pixels() {
        let mut image = RgbaImage::new(2, 2);
        image.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        image.put_pixel(1, 0, image::Rgba([0, 255, 0, 128]));
        image.put_pixel(0, 1, image::Rgba([0, 0, 255, 64]));
        image.put_pixel(1, 1, image::Rgba([10, 20, 30, 0]));
        let dib = encode_dibv5(&image).unwrap();
        assert_eq!(decode_dib(&dib).unwrap(), image);
    }
}
