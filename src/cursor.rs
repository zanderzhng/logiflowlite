use crate::{CursorSample, Edge};
use anyhow::{Result, bail};

pub trait Cursor: Send {
    fn sample(&self) -> Result<CursorSample>;
    fn warp(&self, edge: Edge, relative_along: f64) -> Result<()>;
}

pub fn create() -> Result<Box<dyn Cursor>> {
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(macos::MacCursor))
    }
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows::WindowsCursor::new()))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    bail!("only macOS and Windows are supported")
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Size {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        origin: Point,
        size: Size,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayBounds(display: u32) -> Rect;
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> Point;
        fn CGEventGetFlags(event: *const c_void) -> u64;
        fn CGWarpMouseCursorPosition(point: Point) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: *const c_void);
    }
    fn control_from_event_flags(flags: u64) -> bool {
        flags & (1 << 18) != 0
    }

    pub struct MacCursor;
    impl Cursor for MacCursor {
        fn sample(&self) -> Result<CursorSample> {
            let (left, right, top, bottom) = desktop_bounds()?;
            let event = unsafe { CGEventCreate(std::ptr::null()) };
            if event.is_null() {
                bail!("CGEventCreate failed");
            }
            let point = unsafe { CGEventGetLocation(event) };
            // Modifier flags belong to the same session snapshot as the pointer.
            // Key-state polling can return false while the event carries Control.
            let control = control_from_event_flags(unsafe { CGEventGetFlags(event) });
            unsafe {
                CFRelease(event);
            }
            Ok(CursorSample {
                x: point.x,
                y: point.y,
                left,
                right,
                top,
                bottom,
                control_down: control,
            })
        }

        fn warp(&self, edge: Edge, relative_along: f64) -> Result<()> {
            let (left, right, top, bottom) = desktop_bounds()?;
            let along = relative_along.clamp(0.0, 1.0);
            let point = match edge {
                Edge::Left => Point {
                    x: left + 8.0,
                    y: top + along * (bottom - top),
                },
                Edge::Right => Point {
                    x: right - 9.0,
                    y: top + along * (bottom - top),
                },
                Edge::Top => Point {
                    x: left + along * (right - left),
                    y: top + 8.0,
                },
                Edge::Bottom => Point {
                    x: left + along * (right - left),
                    y: bottom - 9.0,
                },
            };
            if unsafe { CGWarpMouseCursorPosition(point) } != 0 {
                bail!("CGWarpMouseCursorPosition failed; grant Accessibility permission")
            }
            Ok(())
        }
    }

    fn desktop_bounds() -> Result<(f64, f64, f64, f64)> {
        let mut displays = [0u32; 32];
        let mut count = 0u32;
        if unsafe {
            CGGetActiveDisplayList(displays.len() as u32, displays.as_mut_ptr(), &mut count)
        } != 0
            || count == 0
        {
            bail!("no active display is currently available");
        }
        let mut left = f64::MAX;
        let mut right = f64::MIN;
        let mut top = f64::MAX;
        let mut bottom = f64::MIN;
        for display in &displays[..count as usize] {
            let rect = unsafe { CGDisplayBounds(*display) };
            left = left.min(rect.origin.x);
            right = right.max(rect.origin.x + rect.size.width);
            top = top.min(rect.origin.y);
            bottom = bottom.max(rect.origin.y + rect.size.height);
        }
        Ok((left, right, top, bottom))
    }

    #[cfg(test)]
    mod tests {
        use super::control_from_event_flags;

        #[test]
        fn control_uses_session_event_modifier_flag() {
            // Captured failure: key-state polling was false at x=0 while
            // the session event's Control flag was set.
            assert!(control_from_event_flags(1 << 18));
            assert!(control_from_event_flags((1 << 18) | (1 << 17)));
            assert!(!control_from_event_flags(0));
            assert!(!control_from_event_flags((1 << 17) | (1 << 20)));
        }
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
        fn SetCursorPos(x: i32, y: i32) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    }
    pub struct WindowsCursor;
    impl WindowsCursor {
        pub fn new() -> Self {
            unsafe {
                SetProcessDpiAwarenessContext(-4);
            }
            Self
        }
    }
    impl Cursor for WindowsCursor {
        fn sample(&self) -> Result<CursorSample> {
            let mut point = Point { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut point) } == 0 {
                bail!("GetCursorPos failed");
            }
            let left = unsafe { GetSystemMetrics(76) };
            let top = unsafe { GetSystemMetrics(77) };
            let right = left + unsafe { GetSystemMetrics(78) };
            let bottom = top + unsafe { GetSystemMetrics(79) };
            Ok(CursorSample {
                x: point.x as f64,
                y: point.y as f64,
                left: left as f64,
                right: right as f64,
                top: top as f64,
                bottom: bottom as f64,
                control_down: unsafe { GetAsyncKeyState(0x11) } < 0,
            })
        }

        fn warp(&self, edge: Edge, relative_along: f64) -> Result<()> {
            let left = unsafe { GetSystemMetrics(76) };
            let top = unsafe { GetSystemMetrics(77) };
            let right = left + unsafe { GetSystemMetrics(78) };
            let bottom = top + unsafe { GetSystemMetrics(79) };
            let along = relative_along.clamp(0.0, 1.0);
            let (x, y) = match edge {
                Edge::Left => (left + 8, top + (along * f64::from(bottom - top)) as i32),
                Edge::Right => (right - 9, top + (along * f64::from(bottom - top)) as i32),
                Edge::Top => (left + (along * f64::from(right - left)) as i32, top + 8),
                Edge::Bottom => (left + (along * f64::from(right - left)) as i32, bottom - 9),
            };
            if unsafe { SetCursorPos(x, y) } == 0 {
                bail!("SetCursorPos failed")
            }
            Ok(())
        }
    }
}
