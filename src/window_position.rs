use std::{fs::File, io, mem::size_of, path::Path};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use slint::{PhysicalPosition, Window};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
    },
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
        WindowsAndMessaging::{
            GetWindowPlacement, GetWindowRect, IsIconic, IsZoomed, WINDOWPLACEMENT,
            WS_OVERLAPPEDWINDOW,
        },
    },
};

const TITLEBAR_VISIBLE_WIDTH: i32 = 64;
const TITLEBAR_VISIBLE_HEIGHT: i32 = 32;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct SavedPosition {
    x: i32,
    y: i32,
}

pub(crate) fn restore(window: &Window, file: Option<&Path>, preferred_size: (f32, f32)) {
    let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let Some(primary) = monitor_info(primary) else {
        return;
    };
    let saved = file.and_then(load_position);
    let saved_area = saved.and_then(visible_monitor).map(|info| info.rcWork);
    let position = startup_position(
        saved,
        saved_area,
        primary.rcWork,
        outer_size(preferred_size),
    );
    // Provide the outer coordinates before Slint creates and displays the native window.
    window.set_position(PhysicalPosition::new(position.x, position.y));
}

pub(crate) fn save(window: &Window, path: &Path) {
    let handle = window.window_handle();
    let Ok(handle) = handle.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as _;
    let mut rect = RECT::default();

    // Use the normal placement when closing a minimized or maximized window, and save in screen
    // coordinates so moving the taskbar does not move the original desktop position.
    let position = unsafe {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut placement) == 0 {
                return;
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
            let Some(info) = monitor_info(monitor) else {
                return;
            };
            SavedPosition {
                x: placement.rcNormalPosition.left + info.rcWork.left - info.rcMonitor.left,
                y: placement.rcNormalPosition.top + info.rcWork.top - info.rcMonitor.top,
            }
        } else {
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return;
            }
            SavedPosition {
                x: rect.left,
                y: rect.top,
            }
        }
    };
    // A missing or unwritable preference must not interfere with closing the app.
    let _ = store_position(path, position);
}

fn visible_monitor(position: SavedPosition) -> Option<MONITORINFO> {
    let point = POINT {
        x: position.x,
        y: position.y,
    };
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
    if let Some(info) = monitor_info(monitor) {
        return Some(info);
    }
    // Allow a partly off-screen frame while a corner of its title bar is still on a display.
    let titlebar = RECT {
        left: position.x,
        top: position.y,
        right: position.x.saturating_add(TITLEBAR_VISIBLE_WIDTH),
        bottom: position.y.saturating_add(TITLEBAR_VISIBLE_HEIGHT),
    };
    monitor_info(unsafe { MonitorFromRect(&titlebar, MONITOR_DEFAULTTONULL) })
}

fn monitor_info(handle: HMONITOR) -> Option<MONITORINFO> {
    if handle.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    (unsafe { GetMonitorInfoW(handle, &mut info) } != 0).then_some(info)
}

fn outer_size((width, height): (f32, f32)) -> (i32, i32) {
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    let scale = dpi as f32 / 96.0;
    let mut rect = RECT {
        right: (width * scale).round() as i32,
        bottom: (height * scale).round() as i32,
        ..Default::default()
    };
    // Slint's preferred size describes the client area; include the standard window frame.
    unsafe { AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, 0, 0, dpi) };
    (rect.right - rect.left, rect.bottom - rect.top)
}

fn startup_position(
    saved: Option<SavedPosition>,
    saved_area: Option<RECT>,
    primary_area: RECT,
    (width, height): (i32, i32),
) -> SavedPosition {
    if let Some((saved, area)) = saved.zip(saved_area) {
        // Keep enough of the title bar visible to recover a window after a display or taskbar change.
        return SavedPosition {
            x: saved.x.clamp(
                area.left,
                (area.right - TITLEBAR_VISIBLE_WIDTH).max(area.left),
            ),
            y: saved.y.clamp(
                area.top,
                (area.bottom - TITLEBAR_VISIBLE_HEIGHT).max(area.top),
            ),
        };
    }
    SavedPosition {
        x: primary_area.left + (primary_area.right - primary_area.left - width).max(0) / 2,
        y: primary_area.top + (primary_area.bottom - primary_area.top - height).max(0) / 2,
    }
}

fn load_position(path: &Path) -> Option<SavedPosition> {
    serde_json::from_reader(File::open(path).ok()?).ok()
}

fn store_position(path: &Path, position: SavedPosition) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("window position directory is unavailable"))?;
    let file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(file.as_file(), &position)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work_area(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn centers_on_the_main_work_area_without_a_valid_saved_monitor() {
        let primary = work_area(0, 40, 1920, 1080);
        let expected = SavedPosition { x: 480, y: 200 };
        assert_eq!(startup_position(None, None, primary, (960, 720)), expected);
        assert_eq!(
            startup_position(
                Some(SavedPosition { x: -1620, y: 200 }),
                None,
                primary,
                (960, 720)
            ),
            expected
        );
    }

    #[test]
    fn keeps_a_valid_position_on_a_display_left_of_the_primary() {
        let primary = work_area(0, 0, 1920, 1040);
        let left_display = work_area(-1920, 0, 0, 1080);
        let saved = SavedPosition { x: -1560, y: 280 };
        assert_eq!(
            startup_position(Some(saved), Some(left_display), primary, (960, 720)),
            saved
        );
    }

    #[test]
    fn keeps_the_window_accessible_if_the_saved_display_work_area_changes() {
        let primary = work_area(40, 60, 1920, 1080);
        let saved = SavedPosition { x: 0, y: 26 };
        assert_eq!(
            startup_position(Some(saved), Some(primary), primary, (960, 720)),
            SavedPosition { x: 40, y: 60 }
        );
    }

    #[test]
    fn remembers_the_latest_position_and_ignores_an_invalid_file() {
        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("window-position.json");
        assert_eq!(load_position(&path), None);
        std::fs::write(&path, "damaged").unwrap();
        assert_eq!(load_position(&path), None);

        store_position(&path, SavedPosition { x: -420, y: 65 }).unwrap();
        assert_eq!(load_position(&path), Some(SavedPosition { x: -420, y: 65 }));
        store_position(&path, SavedPosition { x: 235, y: 40 }).unwrap();
        assert_eq!(load_position(&path), Some(SavedPosition { x: 235, y: 40 }));
    }
}
