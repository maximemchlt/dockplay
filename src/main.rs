//! DockPlay: a capsule beside the rustyfiles Dock with what is playing. An add-on: a program of its own, never code inside the Dock.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod dock;
mod draw;
mod look;
mod media;
mod source;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use rf_glass::{GlassEffects, GlassOptions, GlassState};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

use media::{Button, Msg, Track};

const CLASS: PCWSTR = w!("DockPlay.Capsule");
const PREVIEW_CLASS: PCWSTR = w!("DockPlay.Preview");
const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: PCWSTR = w!("DockPlay");
const SETTINGS: PCWSTR = w!(r"Software\DockPlay");
const SOURCES: PCWSTR = w!("Sources");
/// The media thread has something new in `TRACK`.
const WM_TRACK: u32 = WM_APP + 1;
const TICK: usize = 1;
const TRACK_FRAME: usize = 2;
const BACKGROUND_FRAME: usize = 3;
const PREVIEW_TICK: usize = 4;
const TRACK_TRANSITION: Duration = Duration::from_millis(240);
const BACKGROUND_TRANSITION: Duration = Duration::from_millis(320);
const PLAY_TRANSITION: Duration = Duration::from_millis(180);
const PREVIEW_TRANSITION: Duration = Duration::from_millis(210);

struct Preview {
    hwnd: HWND,
    painter: Option<draw::Painter>,
    rect: Option<RECT>,
    hover_since: Option<Instant>,
    last_inside: Instant,
    hover: Option<Button>,
    seek_hover: bool,
    opening: Option<Instant>,
    glass: bool,
}

struct BackgroundTransition {
    from: f32,
    started: Instant,
}

struct TrackTransition {
    previous: Track,
    started: Instant,
    width: f32,
}

impl TrackTransition {
    fn progress(&self) -> f32 {
        let t = (self.started.elapsed().as_secs_f32() / TRACK_TRANSITION.as_secs_f32()).min(1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

static TRACK: Mutex<Option<Track>> = Mutex::new(None);

struct App {
    hwnd: HWND,
    media: Sender<Msg>,
    /// The player picked in the menu.
    chosen: Option<String>,
    painter: Option<draw::Painter>,
    track: Option<Track>,
    transition: Option<TrackTransition>,
    play_started: Option<Instant>,
    preview: Preview,
    look: look::Look,
    look_at: look::LookStamp,
    dock: Option<dock::Dock>,
    /// The Dock process whose windows are watched.
    hook: Option<(u32, HWINEVENTHOOK)>,
    rect: RECT,
    shown: bool,
    glass: bool,
    shared_background: bool,
    background_opacity: f32,
    background_transition: Option<BackgroundTransition>,
    /// The glass is the light one (dark text), by what is behind it.
    light: bool,
    pointer: bool,
    hover: Option<Button>,
    painted: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app. A message that arrives while the app is at work is left out: the next tick looks at everything again.
fn with(f: impl FnOnce(&mut App)) {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut()
            && let Some(app) = a.as_mut()
        {
            f(app);
        }
    });
}

fn main() -> Result<()> {
    unsafe {
        // Open again (or after an update) replaces the copy that runs; Remove only ends it.
        // A copy that runs as administrator never gets the message: five seconds, then it stays.
        for _ in 0..100 {
            let Ok(old) = FindWindowW(CLASS, None) else { break };
            let _ = PostMessageW(Some(old), WM_CLOSE, WPARAM(0), LPARAM(0));
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if std::env::args().any(|a| a == "--uninstall") {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, SETTINGS);
            return set_autostart(false);
        }
        if FindWindowW(CLASS, None).is_ok() {
            return Ok(()); // two capsules would stand on each other
        }
        if autostart() {
            // an update moved the program
            let _ = set_autostart(true);
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: instance, lpszClassName: CLASS, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
        RegisterClassW(&class);
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(preview_proc), lpszClassName: PREVIEW_CLASS, ..class });
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        let hwnd = CreateWindowExW(ex, CLASS, w!("DockPlay"), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance), None)?;
        let preview = CreateWindowExW(ex, PREVIEW_CLASS, w!("DockPlay"), WS_POPUP, 0, 0, 1, 1, Some(hwnd), None, Some(instance), None)?;
        let to = hwnd.0 as isize;
        let media = media::follow(media::Wish { hidden: hidden(&sources()), ..Default::default() }, move |t| {
            *TRACK.lock().unwrap_or_else(|p| p.into_inner()) = t;
            let _ = PostMessageW(Some(HWND(to as _)), WM_TRACK, WPARAM(0), LPARAM(0));
        });
        let look_at = look::stamp();
        let look = look::read(look_at);
        let light = !look.dark;
        APP.with(|a| {
            *a.borrow_mut() = Some(App {
                hwnd,
                media,
                chosen: None,
                painter: None,
                track: None,
                transition: None,
                play_started: None,
                preview: Preview {
                    hwnd: preview, painter: None, rect: None, hover_since: None,
                    last_inside: Instant::now(), hover: None, seek_hover: false, opening: None, glass: false,
                },
                look,
                look_at,
                dock: None,
                hook: None,
                rect: RECT::default(),
                shown: false,
                glass: false,
                shared_background: false,
                background_opacity: 1.0,
                background_transition: None,
                light,
                pointer: false,
                hover: None,
                painted: false,
            });
        });
        SetTimer(Some(hwnd), TICK, 500, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

impl App {
    /// Looks at the Dock again and puts the capsule where it belongs.
    fn follow_dock(&mut self) {
        // Without music there is nothing to place, so the Dock is not looked for.
        if self.track.is_some() {
            self.dock = dock::find().or(self.dock.filter(|_| self.dock_alive()));
            self.watch();
        }
        self.arrange();
    }

    /// The Dock's process still has windows (a panel that is open hides its island's resting shape for a moment).
    fn dock_alive(&self) -> bool {
        self.dock.is_some_and(|d| unsafe {
            let mut alive = false;
            unsafe extern "system" fn each(h: HWND, p: LPARAM) -> windows::core::BOOL {
                let want = unsafe { &mut *(p.0 as *mut (u32, bool)) };
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
                want.1 |= pid == want.0;
                (!want.1).into()
            }
            let mut want = (d.pid, false);
            let _ = EnumWindows(Some(each), LPARAM(&raw mut want as isize));
            alive |= want.1;
            alive
        })
    }

    /// Hears at once when the Dock shows, hides or moves; the tick is the net under it.
    fn watch(&mut self) {
        let pid = self.dock.map(|d| d.pid);
        if self.hook.map(|h| h.0) == pid {
            return;
        }
        unsafe {
            if let Some((_, h)) = self.hook.take() {
                let _ = UnhookWinEvent(h);
            }
            if let Some(pid) = pid {
                self.hook = Some((pid, SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_LOCATIONCHANGE, None, Some(dock_moved), pid, 0, WINEVENT_OUTOFCONTEXT)));
            }
        }
    }

    fn arrange(&mut self) {
        // A Dock that hides itself does not take the capsule from under the pointer.
        let show = self.track.is_some() && self.dock.is_some_and(|d| d.right.visible || (self.shown && self.pointer));
        unsafe {
            if !show {
                self.end_transition();
                self.play_started = None;
                let _ = KillTimer(Some(self.hwnd), TRACK_FRAME);
                self.end_background_transition();
                self.close_preview();
                if self.shown {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    self.shown = false;
                    self.pointer = false;
                    self.hover = None;
                }
                return;
            }
            if self.painter.is_none() {
                self.painter = draw::Painter::new(self.hwnd).ok();
                if let (Some(p), Some(t)) = (&mut self.painter, &self.track) {
                    p.set_cover(&t.art);
                }
                self.painted = false;
            }
            let (Some(p), Some(t), Some(d)) = (&self.painter, &self.track, &self.dock) else { return };
            let height = d.right.glass.bottom - d.right.glass.top;
            let wanted = p.wanted_width(t, &self.look, height as f32);
            let target = dock::place(d, wanted);
            let rect = if let Some(animation) = &self.transition {
                let width = (target.right - target.left) as f32;
                let width = animation.width + (width - animation.width) * animation.progress();
                dock::place(d, width)
            } else {
                target
            };
            let sized = (rect.right - rect.left, height) != (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top);
            let shared_background = d.shares_background(rect);
            let covered_by_bar = shared_background && d.backdrop.is_some_and(|(band, _)| window_is_above(band, self.hwnd));
            self.update_background(shared_background);
            if rect != self.rect || !self.shown {
                self.rect = rect;
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), rect.left, rect.top, rect.right - rect.left, height, SWP_NOACTIVATE);
            } else if covered_by_bar {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            if sized || !self.painted {
                self.cut_glass();
            }
            if sized || !self.painted || self.transition.is_some() || self.play_started.is_some() {
                self.paint();
            }
            if !self.shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                rf_glass::shown(self.hwnd.0 as isize);
                self.shown = true;
            }
        }
    }

    /// Gives the capsule its glass, or its new size.
    fn cut_glass(&mut self) {
        let id = self.hwnd.0 as isize;
        if self.look.solid {
            rf_glass::detach(id);
            self.glass = false;
            return;
        }
        let (w, h) = ((self.rect.right - self.rect.left) as f32, (self.rect.bottom - self.rect.top) as f32);
        let options = GlassOptions { radius_px: Some(self.look.radius_px(h)), cut_corners: true, shape: Some([0.0, 0.0, w, h]), ..GlassOptions::window(!self.light) };
        rf_glass::set_look(self.look.glass);
        if self.glass {
            rf_glass::set_options(id, options);
        } else {
            self.glass = rf_glass::attach_with(id, options);
        }
        self.apply_background_opacity();
    }

    fn paint(&mut self) {
        let play = self.play_progress();
        let (Some(p), Some(t)) = (&mut self.painter, &self.track) else { return };
        let size = ((self.rect.right - self.rect.left) as u32, (self.rect.bottom - self.rect.top) as u32);
        let glass_ink = match self.light {
            false => [1.0, 1.0, 1.0, 0.94],
            true => [0.0, 0.0, 0.0, 0.9],
        };
        let opacity = self.background_opacity;
        let ink = if self.glass {
            std::array::from_fn(|i| self.look.ink[i] + (glass_ink[i] - self.look.ink[i]) * opacity)
        } else {
            self.look.ink
        };
        let fill = (!self.glass && opacity > 0.0).then(|| {
            let mut fill = self.look.fill;
            fill[3] *= opacity;
            fill
        });
        let transition = self.transition.as_ref().map(|animation| (&animation.previous, animation.progress()));
        self.painted = p.paint(t, &self.look, size, ink, fill, self.hover, transition, play).is_ok();
        if !self.painted {
            // the graphics device went away: the next tick makes a new one
            self.painter = None;
            self.end_transition();
        }
    }

    fn update_background(&mut self, shared: bool) {
        if self.shared_background == shared && self.shown {
            return;
        }
        self.shared_background = shared;
        if self.shown && animations_enabled()
            && unsafe { SetTimer(Some(self.hwnd), BACKGROUND_FRAME, 16, None) } != 0
        {
            self.background_transition = Some(BackgroundTransition {
                from: self.background_opacity,
                started: Instant::now(),
            });
        } else {
            self.end_background_transition();
            self.background_opacity = if shared { 0.0 } else { 1.0 };
            self.painted = false;
        }
    }

    fn end_background_transition(&mut self) {
        if self.background_transition.take().is_some() {
            let _ = unsafe { KillTimer(Some(self.hwnd), BACKGROUND_FRAME) };
        }
    }

    fn apply_background_opacity(&self) {
        if self.glass {
            rf_glass::set_effects(self.hwnd.0 as isize, GlassEffects {
                opacity: self.background_opacity,
                ..GlassEffects::default()
            });
        }
    }

    fn background_frame(&mut self) {
        if self.shared_background && self.dock.and_then(|d| d.backdrop).is_some_and(|(band, _)| window_is_above(band, self.hwnd)) {
            let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
        }
        let Some(transition) = &self.background_transition else { return };
        let t = (transition.started.elapsed().as_secs_f32() / BACKGROUND_TRANSITION.as_secs_f32()).min(1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        let target = if self.shared_background { 0.0 } else { 1.0 };
        self.background_opacity = transition.from + (target - transition.from) * eased;
        if t >= 1.0 {
            self.end_background_transition();
        }
        self.apply_background_opacity();
        self.paint();
    }

    fn tick(&mut self) {
        let at = look::stamp();
        if at != self.look_at {
            self.look_at = at;
            self.look = look::read(at);
            self.light = !self.look.dark;
            self.painted = false;
            self.configure_preview_glass();
        }
        if self.shown && self.glass {
            let id = self.hwnd.0 as isize;
            if matches!(rf_glass::state(id), GlassState::Failed(_)) {
                self.glass = false;
                self.look.solid = true;
                self.painted = false;
            } else if self.look.adaptive && !self.shared_background && self.background_transition.is_none()
                && let Some(luma) = rf_glass::backdrop_luma(id)
            {
                let light = wants_light(self.light, luma);
                if light != self.light {
                    self.light = light;
                    self.painted = false;
                }
            }
        }
        self.follow_dock();
    }

    fn new_track(&mut self, t: Option<Track>) {
        if t.is_none() {
            self.end_transition();
        }
        if let (Some(old), Some(next), Some(painter)) = (&self.track, &t, &mut self.painter)
            && self.shown
            && (old.title != next.title || old.artist != next.artist || (old.art != next.art && self.transition.is_none()))
            && animations_enabled()
            && unsafe { SetTimer(Some(self.hwnd), TRACK_FRAME, 16, None) } != 0
        {
            painter.remember_cover();
            self.transition = Some(TrackTransition {
                previous: old.clone(),
                started: Instant::now(),
                width: (self.rect.right - self.rect.left) as f32,
            });
        }
        if let (Some(p), Some(t)) = (&mut self.painter, &t)
            && self.track.as_ref().is_none_or(|old| old.art != t.art)
        {
            p.set_cover(&t.art);
        }
        if let (Some(old), Some(next)) = (&self.track, &t)
            && old.playing != next.playing && self.shown && animations_enabled()
            && unsafe { SetTimer(Some(self.hwnd), TRACK_FRAME, 16, None) } != 0
        {
            self.play_started = Some(Instant::now());
        }
        if let (Some(p), Some(next)) = (&mut self.preview.painter, &t)
            && self.track.as_ref().is_none_or(|old| old.art != next.art)
        {
            p.set_cover(&next.art);
        }
        // (what a screen reader calls the window)
        let name = t.as_ref().map_or("DockPlay".into(), |t| format!("{} - {}", t.title, t.artist));
        let _ = unsafe { SetWindowTextW(self.hwnd, &HSTRING::from(name)) };
        self.track = t;
        self.painted = false;
        self.follow_dock();
        self.paint_preview();
    }

    fn end_transition(&mut self) {
        if self.transition.take().is_some() {
            if let Some(painter) = &mut self.painter {
                painter.forget_cover();
            }
        }
    }

    fn track_frame(&mut self) {
        if self.transition.as_ref().is_some_and(|animation| animation.started.elapsed() >= TRACK_TRANSITION) {
            self.end_transition();
            self.painted = false;
        }
        if self.play_started.is_some_and(|started| started.elapsed() >= PLAY_TRANSITION) {
            self.play_started = None;
            self.painted = false;
        }
        if self.transition.is_none() && self.play_started.is_none() {
            let _ = unsafe { KillTimer(Some(self.hwnd), TRACK_FRAME) };
        }
        self.arrange();
        self.paint_preview();
    }

    fn play_progress(&self) -> Option<f32> {
        self.play_started.map(|started| {
            let t = (started.elapsed().as_secs_f32() / PLAY_TRANSITION.as_secs_f32()).min(1.0);
            t * t * (3.0 - 2.0 * t)
        })
    }

    fn media_at(&self, x: i32) -> bool {
        let height = (self.rect.bottom - self.rect.top) as f32;
        let width = (self.rect.right - self.rect.left) as f32;
        x as f32 >= 5.0 * height / 48.0 && (x as f32) < width - 98.0 * height / 48.0
    }

    fn preview_tick(&mut self) {
        let mut cursor = POINT::default();
        if !self.shown || self.track.is_none() || unsafe { GetCursorPos(&mut cursor) }.is_err() {
            self.close_preview();
            return;
        }
        let over_media = contains(self.rect, cursor) && self.media_at(cursor.x - self.rect.left)
            && unsafe { WindowFromPoint(cursor) } == self.hwnd;
        let over_preview = self.preview.rect.is_some_and(|rect| contains(rect, cursor))
            && unsafe { WindowFromPoint(cursor) } == self.preview.hwnd;
        if over_media || over_preview {
            self.preview.last_inside = Instant::now();
        }
        if self.preview.rect.is_some() {
            if self.preview.last_inside.elapsed() >= Duration::from_millis(300) {
                self.close_preview();
            } else {
                if self.preview.opening.is_some_and(|start| start.elapsed() >= PREVIEW_TRANSITION) {
                    self.preview.opening = None;
                    unsafe { SetTimer(Some(self.hwnd), PREVIEW_TICK, 50, None) };
                }
                if !over_preview {
                    self.preview.hover = None;
                    self.preview.seek_hover = false;
                }
                self.move_preview();
                self.paint_preview();
            }
        } else if over_media {
            let started = self.preview.hover_since.get_or_insert_with(Instant::now);
            if started.elapsed() >= Duration::from_millis(330) {
                self.show_preview();
            }
        } else {
            self.close_preview();
        }
    }

    fn show_preview(&mut self) {
        if self.preview.painter.is_none() {
            self.preview.painter = draw::Painter::new(self.preview.hwnd).ok();
            if let (Some(painter), Some(track)) = (&mut self.preview.painter, &self.track) {
                painter.set_cover(&track.art);
            }
        }
        if self.preview.painter.is_some() {
            if animations_enabled() && unsafe { SetTimer(Some(self.hwnd), PREVIEW_TICK, 16, None) } != 0 {
                self.preview.opening = Some(Instant::now());
            }
            self.move_preview();
            self.configure_preview_glass();
            self.paint_preview();
            if self.preview.rect.is_some() {
                let _ = unsafe { ShowWindow(self.preview.hwnd, SW_SHOWNOACTIVATE) };
                rf_glass::shown(self.preview.hwnd.0 as isize);
            }
        } else {
            self.close_preview();
        }
    }

    fn preview_reveal(&self) -> f32 {
        self.preview.opening.map_or(1.0, |started| {
            let t = (started.elapsed().as_secs_f32() / PREVIEW_TRANSITION.as_secs_f32()).min(1.0);
            1.0 - (1.0 - t).powi(3)
        })
    }

    fn move_preview(&mut self) {
        let unit = (self.rect.bottom - self.rect.top) as f32 / 48.0;
        let width = (draw::PREVIEW_WIDTH * unit).round() as i32;
        let height = (draw::PREVIEW_HEIGHT * unit).round() as i32;
        let gap = (8.0 * unit).round() as i32;
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            if !GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool() {
                return;
            }
            let area = monitor.rcMonitor;
            let left = (self.rect.right - width).min(area.right - width).max(area.left);
            let slide = (8.0 * unit * (1.0 - self.preview_reveal())).round() as i32;
            let top = if self.dock.is_some_and(|dock| dock.at_top) {
                self.rect.bottom + gap - slide
            } else {
                self.rect.top - gap - height + slide
            };
            let rect = RECT { left, top, right: left + width, bottom: top + height };
            if self.preview.rect != Some(rect)
                && SetWindowPos(self.preview.hwnd, Some(HWND_TOPMOST), left, top, width, height, SWP_NOACTIVATE).is_ok()
            {
                self.preview.rect = Some(rect);
            }
        }
    }

    fn configure_preview_glass(&mut self) {
        let Some(rect) = self.preview.rect else { return };
        let id = self.preview.hwnd.0 as isize;
        if self.look.solid {
            if self.preview.glass {
                rf_glass::detach(id);
                self.preview.glass = false;
            }
            return;
        }
        let height = (rect.bottom - rect.top) as f32;
        let options = GlassOptions {
            radius_px: Some(17.0 * height / draw::PREVIEW_HEIGHT),
            cut_corners: true,
            ..GlassOptions::window(self.look.dark)
        };
        rf_glass::set_look(self.look.glass);
        if self.preview.glass {
            rf_glass::set_options(id, options);
        } else {
            self.preview.glass = rf_glass::attach_with(id, options);
        }
        self.fade_preview_glass(self.preview_reveal());
    }

    fn fade_preview_glass(&self, opacity: f32) {
        if self.preview.glass {
            rf_glass::set_effects(self.preview.hwnd.0 as isize, GlassEffects { opacity, ..GlassEffects::default() });
        }
    }

    fn paint_preview(&mut self) {
        let play = self.play_progress();
        let opacity = self.preview_reveal();
        self.fade_preview_glass(opacity);
        let glass = self.preview.glass && matches!(rf_glass::state(self.preview.hwnd.0 as isize), GlassState::Running);
        if let (Some(rect), Some(painter), Some(track)) = (self.preview.rect, &mut self.preview.painter, &self.track) {
            let size = ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32);
            if painter.paint_preview(track, &self.look, size, self.preview.hover, play, opacity, glass, self.preview.seek_hover).is_err() {
                self.close_preview();
                self.preview.painter = None;
            }
        }
    }

    fn close_preview(&mut self) {
        self.preview.hover_since = None;
        self.preview.hover = None;
        self.preview.seek_hover = false;
        self.preview.opening = None;
        if self.preview.rect.take().is_some() {
            let _ = unsafe { ShowWindow(self.preview.hwnd, SW_HIDE) };
        }
        if self.preview.glass {
            rf_glass::detach(self.preview.hwnd.0 as isize);
            self.preview.glass = false;
        }
        let _ = unsafe { KillTimer(Some(self.hwnd), PREVIEW_TICK) };
    }

    fn preview_button(&self, x: i32, y: i32) -> Option<Button> {
        let rect = self.preview.rect?;
        draw::preview_button_at(x as f32, y as f32, (rect.bottom - rect.top) as f32 / draw::PREVIEW_HEIGHT)
            .filter(|&button| self.track.as_ref().is_some_and(|track| draw::enabled(track, button)))
    }

    fn preview_media_at(&self, x: i32, y: i32) -> bool {
        self.preview.rect.is_some_and(|rect| {
            let unit = (rect.bottom - rect.top) as f32 / draw::PREVIEW_HEIGHT;
            let (x, y) = (x as f32 / unit, y as f32 / unit);
            ((16.0..148.0).contains(&x) && (16.0..148.0).contains(&y))
                || ((166.0..402.0).contains(&x) && (15.0..66.0).contains(&y))
        })
    }

    fn preview_seek(&self, x: i32, y: i32) -> Option<i64> {
        let rect = self.preview.rect?;
        let fraction = draw::preview_seek_at(x as f32, y as f32, (rect.right - rect.left) as f32, (rect.bottom - rect.top) as f32 / draw::PREVIEW_HEIGHT)?;
        self.track.as_ref()?.timeline.as_ref()?.seek_position(fraction)
    }

    fn open_source(&mut self) {
        if let Some(track) = &self.track {
            source::open(track.source.clone(), track.title.clone());
            self.close_preview();
        }
    }

    fn pointer_at(&mut self, x: i32) {
        if !self.pointer {
            self.pointer = true;
            rf_glass::pointer_over(self.hwnd.0 as isize);
            let mut leave = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            let _ = unsafe { TrackMouseEvent(&mut leave) };
        }
        self.set_hover(self.button(x));
        if self.media_at(x) && self.preview.hover_since.is_none() {
            self.preview.hover_since = Some(Instant::now());
            unsafe { SetTimer(Some(self.hwnd), PREVIEW_TICK, 50, None) };
        }
    }

    fn button(&self, x: i32) -> Option<Button> {
        draw::button_at(x as f32, (self.rect.right - self.rect.left) as f32, (self.rect.bottom - self.rect.top) as f32)
            .filter(|&b| self.track.as_ref().is_some_and(|t| draw::enabled(t, b)))
    }

    fn set_hover(&mut self, b: Option<Button>) {
        if b != self.hover {
            self.hover = b;
            self.paint();
        }
    }
}

fn contains(rect: RECT, point: POINT) -> bool {
    (rect.left..rect.right).contains(&point.x) && (rect.top..rect.bottom).contains(&point.y)
}

fn animations_enabled() -> bool {
    let mut enabled = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut enabled).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    enabled.as_bool()
}

fn window_is_above(candidate: HWND, capsule: HWND) -> bool {
    let mut window = capsule;
    // Both windows are topmost. Check their actual order, which RustyFiles can
    // change while showing or repositioning its own backdrop.
    // (the order can change under the walk, which would then never end)
    for _ in 0..2000 {
        let Ok(above) = (unsafe { GetWindow(window, GW_HWNDPREV) }) else { break };
        if above == candidate {
            return true;
        }
        window = above;
    }
    false
}

/// Light glass with dark text over a bright backdrop, with the Dock's own two limits.
fn wants_light(now: bool, luma: f32) -> bool {
    if now { luma >= 0.46 } else { luma > 0.58 }
}

unsafe extern "system" fn dock_moved(_: HWINEVENTHOOK, _: u32, _: HWND, object: i32, _: i32, _: u32, _: u32) {
    // (the caret and the pointer move too)
    if object == OBJID_WINDOW.0 {
        with(App::follow_dock);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = lp.0 as i16 as i32;
    match msg {
        WM_TIMER if wp.0 == TRACK_FRAME => with(App::track_frame),
        WM_TIMER if wp.0 == BACKGROUND_FRAME => with(App::background_frame),
        WM_TIMER if wp.0 == PREVIEW_TICK => with(App::preview_tick),
        WM_TIMER => with(App::tick),
        WM_TRACK => {
            let t = TRACK.lock().unwrap_or_else(|p| p.into_inner()).clone();
            with(|a| a.new_track(t));
        }
        WM_MOUSEMOVE => with(|a| {
            a.pointer_at(x);
            if (a.media_at(x) && a.track.as_ref().is_some_and(|track| !track.source.is_empty())) || a.button(x).is_some() {
                hand_cursor();
            }
        }),
        WM_MOUSELEAVE => with(|a| {
            a.pointer = false;
            a.set_hover(None);
        }),
        WM_LBUTTONUP => with(|a| {
            if let Some(b) = a.button(x) {
                let _ = a.media.send(Msg::Press(b));
            } else if a.media_at(x) {
                a.open_source();
            }
        }),
        WM_RBUTTONUP => menu(hwnd),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_DESTROY => {
            rf_glass::detach(hwnd.0 as isize);
            unsafe { PostQuitMessage(0) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

unsafe extern "system" fn preview_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = lp.0 as i16 as i32;
    let y = (lp.0 >> 16) as i16 as i32;
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => with(|app| {
            let hover = app.preview_button(x, y);
            let seek_hover = app.preview_seek(x, y).is_some();
            if seek_hover || hover.is_some() || (app.preview_media_at(x, y) && app.track.as_ref().is_some_and(|track| !track.source.is_empty())) {
                hand_cursor();
            }
            if hover != app.preview.hover || seek_hover != app.preview.seek_hover {
                app.preview.hover = hover;
                app.preview.seek_hover = seek_hover;
                app.paint_preview();
            }
        }),
        WM_LBUTTONUP => with(|app| {
            if let Some(button) = app.preview_button(x, y) {
                let _ = app.media.send(Msg::Press(button));
            } else if let Some(position) = app.preview_seek(x, y) && let Some(track) = &app.track {
                let _ = app.media.send(Msg::Seek { source: track.source.clone(), position });
            } else if app.preview_media_at(x, y) {
                app.open_source();
            }
        }),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

fn hand_cursor() {
    unsafe {
        if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
            let _ = SetCursor(Some(cursor));
        }
    }
}

/// The menu's first player (the one before it is "automatic"), and the first of the shown sources.
const PLAYER: usize = 101;
const SOURCE: usize = 1000;

/// The right click's menu. The app is not borrowed while it is open: its messages go on.
fn menu(hwnd: HWND) {
    let french = APP.with(|a| a.borrow().as_ref().is_some_and(|a| a.look.french));
    let on = autostart();
    let mut sources = sources();
    let mut players = media::PLAYERS.lock().unwrap_or_else(|p| p.into_inner()).clone();
    for player in &players {
        sources.entry(player.clone()).or_insert(true);
    }
    players.retain(|p| sources[p]);
    let (chosen, tell) = APP.with(|a| a.borrow().as_ref().map(|a| (a.chosen.clone(), a.media.clone()))).unzip();
    let chosen = chosen.flatten().filter(|c| players.contains(c));
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let (start, quit) = if french { (w!("Démarrer avec Windows"), w!("Quitter")) } else { (w!("Start with Windows"), w!("Quit")) };
        let checked = |on| if on { MF_CHECKED } else { MF_UNCHECKED };
        if players.len() > 1 {
            let _ = AppendMenuW(m, checked(chosen.is_none()), PLAYER - 1, if french { w!("Lecteur : automatique") } else { w!("Player: automatic") });
            for (i, player) in players.iter().enumerate() {
                let _ = AppendMenuW(m, checked(chosen.as_ref() == Some(player)), PLAYER + i, &label(player));
            }
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        }
        if !sources.is_empty() && let Ok(list) = CreatePopupMenu() {
            let shown = sources.values().filter(|on| **on).count();
            for (i, (player, on)) in sources.iter().enumerate() {
                // The last one shown stays: with none, the capsule and this menu would never be back.
                let last = if *on && shown == 1 { MF_GRAYED } else { MF_ENABLED };
                let _ = AppendMenuW(list, checked(*on) | last, SOURCE + i, &label(player));
            }
            // (it goes with the menu)
            let _ = AppendMenuW(m, MF_POPUP, list.0 as usize, if french { w!("Sources affichées") } else { w!("Shown sources") });
        }
        let _ = AppendMenuW(m, if on { MF_CHECKED } else { MF_UNCHECKED }, 1, start);
        let _ = AppendMenuW(m, MF_STRING, 2, quit);
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // (without this a click elsewhere does not close the menu)
        let _ = SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(m);
        match choice.0 {
            1 => {
                let _ = set_autostart(!on);
            }
            2 => {
                let _ = DestroyWindow(hwnd);
            }
            n if n as usize >= SOURCE => {
                if let Some(on) = sources.values_mut().nth(n as usize - SOURCE) {
                    *on = !*on;
                    if save_sources(&sources).is_ok() && let Some(tell) = &tell {
                        let _ = tell.send(Msg::Hide(hidden(&sources)));
                    }
                }
            }
            n if n as usize >= PLAYER - 1 => {
                let player = players.get((n as usize).wrapping_sub(PLAYER)).cloned();
                with(|a| a.chosen = player.clone());
                if let Some(tell) = &tell {
                    let _ = tell.send(Msg::Choose(player));
                }
            }
            _ => {}
        }
    }
}

/// An app's name in the menu, where an & would underline the next letter.
fn label(player: &str) -> HSTRING {
    HSTRING::from(source::app_name(player).replace('&', "&&"))
}

/// The players the menu lists (app id, shown or not). One that is not in it is shown.
fn sources() -> BTreeMap<String, bool> {
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, SETTINGS, SOURCES, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_err() {
            return BTreeMap::new();
        }
        let mut text = vec![0u16; size as usize / 2 + 1];
        size = text.len() as u32 * 2;
        if RegGetValueW(HKEY_CURRENT_USER, SETTINGS, SOURCES, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)).is_err() {
            return BTreeMap::new();
        }
        let text = String::from_utf16_lossy(&text);
        serde_json::from_str(text.trim_end_matches('\0')).unwrap_or_default()
    }
}

fn save_sources(sources: &BTreeMap<String, bool>) -> Result<()> {
    let text = HSTRING::from(serde_json::json!(sources).to_string());
    let bytes = (text.len() as u32 + 1) * 2;
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, SETTINGS, SOURCES, REG_SZ.0, Some(text.as_ptr().cast()), bytes) }.ok()
}

fn hidden(sources: &BTreeMap<String, bool>) -> Vec<String> {
    sources.iter().filter(|(_, on)| !**on).map(|(player, _)| player.clone()).collect()
}

fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, RUN_NAME, RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

fn set_autostart(on: bool) -> Result<()> {
    unsafe {
        if !on {
            let gone = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME);
            return if gone == ERROR_FILE_NOT_FOUND { Ok(()) } else { gone.ok() };
        }
        let exe = std::env::current_exe().unwrap_or_default();
        let line = HSTRING::from(format!("\"{}\"", exe.display()));
        let bytes = (line.len() as u32 + 1) * 2;
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME, REG_SZ.0, Some(line.as_ptr().cast()), bytes).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_does_not_flicker_between_the_two_limits() {
        assert!(!wants_light(false, 0.5));
        assert!(wants_light(true, 0.5));
        assert!(wants_light(false, 0.6) && !wants_light(true, 0.4));
    }
}
