//! Brings the app that owns the media session to the foreground.

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, PROPERTYKEY};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToString};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{AO_NONE, ApplicationActivationManager, IApplicationActivationManager, IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, HSTRING, PCWSTR, PWSTR, Result};

const APP_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
const BROWSERS: &[&str] = &["chrome", "msedge", "firefox", "zen", "brave", "vivaldi", "opera", "chromium", "waterfox", "librewolf"];

/// The name the Start menu gives an app, else what its id says.
pub fn app_name(app_id: &str) -> String {
    unsafe {
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(format!(r"shell:AppsFolder\{app_id}")), None)
            && let Ok(name) = item.GetDisplayName(SIGDN_NORMALDISPLAY)
        {
            let text = name.to_string();
            CoTaskMemFree(Some(name.0.cast()));
            if let Ok(text) = text {
                return text;
            }
        }
    }
    let last = app_id.rsplit(['\\', '!']).next().unwrap_or(app_id);
    last.strip_suffix(".exe").unwrap_or(last).to_string()
}

pub fn open(app_id: String, title: String) {
    if app_id.is_empty() {
        return;
    }
    std::thread::spawn(move || unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
            activate(&app_id, &title);
            CoUninitialize();
        }
    });
}

unsafe fn activate(app_id: &str, title: &str) {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        if unsafe { IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 } {
            unsafe { (*(data.0 as *mut Vec<HWND>)).push(hwnd) };
        }
        true.into()
    }
    let mut windows: Vec<HWND> = Vec::new();
    unsafe { let _ = EnumWindows(Some(collect), LPARAM(&raw mut windows as isize)); }
    let id = app_id.to_lowercase();
    let browser = BROWSERS.iter().copied().find(|name| source_is(&id, name));
    let mut exact = Vec::new();
    let mut fallback = Vec::new();
    for window in windows {
        if window_app_id(window).is_some_and(|value| value.eq_ignore_ascii_case(app_id)) {
            exact.push(window);
        } else if let Some(exe) = executable(window) {
            if browser == Some(exe.as_str()) || source_is(&id, &exe) {
                fallback.push(window);
            }
        }
    }
    if exact.is_empty() {
        exact = fallback;
    }
    if let Some(&first) = exact.first() {
        let matches = browser.is_some() || exact.iter().any(|&h| executable(h).is_some_and(|exe| BROWSERS.contains(&exe.as_str())));
        let tab = matches.then(|| matching_tab(&exact, title).ok().flatten()).flatten();
        let window = tab.as_ref().map_or(first, |(window, _)| *window);
        unsafe {
            if IsIconic(window).as_bool() {
                let _ = ShowWindowAsync(window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(window);
            if let Some((_, tab)) = tab {
                let _ = tab.Select();
            }
        }
    } else if app_id.contains('!') {
        unsafe {
            if let Ok(launcher) = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER) {
                let _ = launcher.ActivateApplication(&HSTRING::from(app_id), PCWSTR::null(), AO_NONE);
            }
        }
    }
}

fn source_is(id: &str, exe: &str) -> bool {
    let exe_id = format!("{exe}.exe");
    id == exe || id == exe_id || id.ends_with(&format!("\\{exe_id}"))
        || id.starts_with(&format!("{exe}!"))
        || id.starts_with(&format!("{exe}-"))
        || id.starts_with(&format!("{exe}toast-"))
        || (exe == "spotify" && id.starts_with("spotifyab.spotifymusic_"))
        || (exe == "brave" && id.starts_with("bravesoftware.brave"))
}

fn executable(window: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        result.ok()?;
        let path = String::from_utf16_lossy(&path[..len as usize]);
        Some(std::path::Path::new(&path).file_stem()?.to_str()?.to_ascii_lowercase())
    }
}

fn window_app_id(window: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(window).ok()?;
        let mut value = store.GetValue(&APP_ID).ok()?;
        let mut text = [0u16; 256];
        let result = PropVariantToString(&value, &mut text);
        let _ = PropVariantClear(&mut value);
        result.ok()?;
        let end = text.iter().position(|&c| c == 0)?;
        (end > 0).then(|| String::from_utf16_lossy(&text[..end]))
    }
}

fn matching_tab(windows: &[HWND], title: &str) -> Result<Option<(HWND, IUIAutomationSelectionItemPattern)>> {
    let title = title.trim().to_lowercase();
    if title.is_empty() {
        return Ok(None);
    }
    unsafe {
        let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let condition = automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_TabItemControlTypeId.0))?;
        let walker = automation.ControlViewWalker()?;
        let mut matched = None;
        for &window in windows {
            let Ok(tabs) = automation.ElementFromHandle(window).and_then(|root| root.FindAll(TreeScope_Descendants, &condition)) else { continue };
            for index in 0..tabs.Length().unwrap_or_default() {
                let Ok(tab) = tabs.GetElement(index) else { continue };
                let Ok(name) = tab.CurrentName() else { continue };
                let name = name.to_string().to_lowercase();
                if name.trim() != title && !name.strip_prefix(&title).is_some_and(|tail| {
                    let tail = tail.trim_start();
                    tail.starts_with(['-', '–', '—', '|', '(', ','])
                }) {
                    continue;
                }
                // A custom tab control inside the web document isn't a browser tab.
                let mut ancestor = walker.GetParentElement(&tab);
                let mut in_document = false;
                while let Ok(element) = ancestor {
                    if element.CurrentControlType().ok() == Some(UIA_DocumentControlTypeId) {
                        in_document = true;
                        break;
                    }
                    ancestor = walker.GetParentElement(&element);
                }
                if in_document {
                    continue;
                }
                let Ok(selection) = tab.GetCurrentPatternAs(UIA_SelectionItemPatternId) else { continue };
                if matched.is_some() {
                    return Ok(None);
                }
                matched = Some((window, selection));
            }
        }
        Ok(matched)
    }
}
