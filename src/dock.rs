//! Where the rustyfiles Dock is, and where the capsule goes beside it.
//!
//! The Dock publishes no position for add-ons, so its islands are found from outside: windows of `rustyfiles.exe` of GPUI's class whose
//! region (the glass) is a rounded shape lying along the bottom or the top edge of the main monitor.
//! shortcut: the main monitor and a Dock at the bottom or the top only, until rustyfiles tells add-ons where its Dock is.

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{COMPLEXREGION, GetMonitorInfoW, GetWindowRgnBox, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, NULLREGION};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::{BOOL, PWSTR};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Island {
    pub glass: RECT,
    /// The whole window: the room the island may grow into under the pointer.
    pub window: RECT,
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dock {
    pub pid: u32,
    /// The island with the clock.
    pub right: Island,
    /// Where the island to its left may reach (the monitor's left edge when there is none).
    pub limit: i32,
    pub at_top: bool,
    /// Bounds of RustyFiles' shared taskbar background on this monitor.
    pub backdrop: Option<(HWND, RECT)>,
}

impl Dock {
    pub fn shares_background(&self, capsule: RECT) -> bool {
        self.backdrop.is_some_and(|(_, band)| {
            band.left <= capsule.left && band.top <= capsule.top
                && band.right >= capsule.right && band.bottom >= capsule.bottom
        })
    }
}
/// The gap the Dock keeps between its islands, and the narrowest capsule that still shows some of the title, for a glass 48 px high.
pub const GAP: f32 = 8.0;
pub const MIN_WIDTH: f32 = 190.0;

pub fn find() -> Option<Dock> {
    let mut windows: Vec<(HWND, bool)> = Vec::new();
    unsafe extern "system" fn each(h: HWND, list: LPARAM) -> BOOL {
        let mut class = [0u16; 64];
        let n = unsafe { GetClassNameW(h, &mut class) } as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        let backdrop = matches!(class.as_str(), "rustyfiles.DockBackdropGlass" | "rustyfiles.DockBackdropLayered");
        if backdrop || class == "GPUI::Window" {
            unsafe { (*(list.0 as *mut Vec<(HWND, bool)>)).push((h, backdrop)) };
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut windows as isize));
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY), &mut info).as_bool() {
            return None;
        }
        let mut found: Vec<(u32, Island)> = Vec::new();
        let mut backdrops = Vec::new();
        for (h, backdrop) in windows {
            let (mut window, mut region) = (RECT::default(), RECT::default());
            let kind = GetWindowRgnBox(h, &mut region);
            if GetWindowRect(h, &mut window).is_err() {
                continue;
            }
            let glass = RECT { left: window.left + region.left, top: window.top + region.top, right: window.left + region.right, bottom: window.top + region.bottom };
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let visible = IsWindowVisible(h).as_bool();
            if backdrop {
                if visible && kind != NULLREGION {
                    backdrops.push((pid, h, if kind.0 == 0 { window } else { glass }));
                }
                continue;
            }
            if kind != COMPLEXREGION {
                continue;
            }
            if on_edge(&glass, &info.rcMonitor, GetDpiForWindow(h) as f32 / 96.0) && is_rustyfiles(pid) {
                found.push((pid, Island { glass, window, visible }));
            }
        }
        let mut dock = pick(&found, &info.rcMonitor)?;
        let clock = dock.right.glass;
        dock.backdrop = backdrops.into_iter().find(|&(pid, _, band)| {
            pid == dock.pid && band.top <= clock.top && band.bottom >= clock.bottom
                && band.left < clock.left && band.right >= clock.right
        }).map(|(_, hwnd, band)| (hwnd, band));
        Some(dock)
    }
}

/// Whether this glass is an island at rest: low, and along the monitor's bottom or top edge. (An open panel is taller, a preview is higher up.)
fn on_edge(g: &RECT, mon: &RECT, scale: f32) -> bool {
    let near = |a: i32, b: i32| ((a - b).abs() as f32) <= 16.0 * scale;
    let inside = g.left >= mon.left && g.right <= mon.right;
    let height = (g.bottom - g.top) as f32;
    inside && height >= 20.0 * scale && height <= 110.0 * scale && (near(g.bottom, mon.bottom) || near(g.top, mon.top))
}

fn pick(found: &[(u32, Island)], mon: &RECT) -> Option<Dock> {
    let &(pid, outermost) = found.iter().max_by_key(|(_, i)| i.glass.right)?;
    let at_top = outermost.glass.top - mon.top < mon.bottom - outermost.glass.bottom;
    let edge = |g: RECT| if at_top { g.top } else { g.bottom };
    // The growing tray has a separate window anchored to the clock's outer corner.
    // The original clock row remains present, including during the animation.
    let &(_, right) = found.iter().filter(|(p, i)| {
        *p == pid && i.glass.right.abs_diff(outermost.glass.right) <= 1
            && edge(i.glass).abs_diff(edge(outermost.glass)) <= 1
    }).min_by_key(|(_, i)| (!i.visible, i.glass.bottom - i.glass.top, i.glass.right - i.glass.left))?;
    let limit = found.iter().filter(|(p, i)| {
        *p == pid && i.glass.right <= right.glass.left && edge(i.glass).abs_diff(edge(right.glass)) <= 1
    }).map(|(_, i)| i.window.right.min(right.glass.left)).max();
    Some(Dock { pid, right, limit: limit.unwrap_or(mon.left), at_top, backdrop: None })
}

/// The capsule's rectangle for the width its text wants: between the islands, or beyond the Dock when there is no room between them.
pub fn place(d: &Dock, wanted: f32) -> RECT {
    let g = d.right.glass;
    let height = g.bottom - g.top;
    let unit = height as f32 / 48.0;
    let gap = (GAP * unit).round() as i32;
    let room = g.left - d.limit - 2 * gap;
    let between = room as f32 >= MIN_WIDTH * unit;
    let width = if between { (wanted.ceil() as i32).min(room) } else { wanted.ceil() as i32 };
    let (right, top) = match (between, d.at_top) {
        (true, _) => (g.left - gap, g.top),
        (false, false) => (g.right, g.top - gap - height),
        (false, true) => (g.right, g.bottom + gap),
    };
    RECT { left: right - width, top, right, bottom: top + height }
}

fn is_rustyfiles(pid: u32) -> bool {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut path = [0u16; 1024];
        let mut n = path.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(process);
        ok && String::from_utf16_lossy(&path[..n as usize]).to_lowercase().ends_with("\\rustyfiles.exe")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }
    /// The three islands as measured on a 1920 x 1080 screen (rustyfiles 1.3.4).
    fn islands() -> Vec<(u32, Island)> {
        let i = |window: RECT, glass: RECT| (7, Island { glass, window, visible: true });
        vec![
            i(r(1656, 1027, 1922, 1089), r(1668, 1030, 1910, 1077)),
            i(r(695, 976, 1225, 1089), r(745, 1029, 1176, 1077)),
            i(r(-2, 1027, 182, 1089), r(10, 1030, 170, 1077)),
        ]
    }

    #[test]
    fn only_a_capsule_inside_the_band_shares_its_background() {
        let mut d = pick(&islands(), &MON).unwrap();
        d.backdrop = Some((HWND::default(), r(0, 1024, 1920, 1080)));
        assert!(d.shares_background(place(&d, 300.0)));
        d.limit = 1600;
        assert!(!d.shares_background(place(&d, 300.0)));
    }

    #[test]
    fn growing_tray_does_not_change_the_capsule_geometry() {
        let mut all = islands();
        let original = pick(&all, &MON).unwrap();
        for top in [1030, 1020, 991] {
            let glass = r(1630, top, 1910, 1077);
            all.push((7, Island { glass, window: glass, visible: true }));
            let with_tray = pick(&all, &MON).unwrap();
            assert_eq!(place(&with_tray, 300.0), place(&original, 300.0));
            all.pop();
        }
    }

    #[test]
    fn the_capsule_stands_between_the_icons_and_the_clock() {
        let d = pick(&islands(), &MON).unwrap();
        assert_eq!((d.right.glass.left, d.limit, d.at_top), (1668, 1225, false));
        assert_eq!(place(&d, 300.0), r(1360, 1030, 1660, 1077));
        assert_eq!(place(&d, 900.0).left, 1233, "a long title stops at the room the icons may grow into");
    }

    #[test]
    fn with_no_room_it_goes_above_the_clock() {
        let mut all = islands();
        all[1].1.window.right = 1600;
        let p = place(&pick(&all, &MON).unwrap(), 300.0);
        assert_eq!((p.right, p.bottom), (1910, 1022));
    }

    #[test]
    fn panels_and_previews_are_no_islands() {
        assert!(on_edge(&r(1668, 1030, 1910, 1077), &MON, 1.0));
        assert!(!on_edge(&r(1459, 476, 1909, 1076), &MON, 1.0), "an open panel");
        assert!(!on_edge(&r(1587, 900, 1790, 938), &MON, 1.0), "a tooltip higher up");
        assert!(pick(&[], &MON).is_none());
    }
}
