//! rustyfiles' look (`look.json`, see its docs/addons.md).

use std::path::PathBuf;
use std::time::SystemTime;

use crate::language::Language;
use rf_glass::LookParams;
use serde_json::Value;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::w;

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub solid: bool,
    pub adaptive: bool,
    radius: f32,
    pub language: Language,
    pub font: String,
    pub text: f32,
    pub glass: LookParams,
    pub fill: [f32; 4],
    pub ink: [f32; 4],
    pub accent: [f32; 4],
}

impl Look {
    pub fn radius_px(&self, height: f32) -> f32 {
        (self.radius * height / 48.0).min(height / 2.0)
    }
}

pub fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUSTYFILES_LOOK") {
        return Some(p.into());
    }
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.ancestors().nth(3)?.join("look.json")));
    beside.filter(|p| p.exists()).or_else(|| Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"rustyfiles-addons\look.json")))
}

fn dock_settings_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join(r"rustyfiles\settings.toml"))
}

#[derive(Clone, Copy, PartialEq)]
pub struct LookStamp {
    app: Option<SystemTime>,
    dock: Option<SystemTime>,
    dark: bool,
}

pub fn stamp() -> LookStamp {
    let modified = |path: Option<PathBuf>| std::fs::metadata(path?).ok()?.modified().ok();
    let mut light = 1u32;
    let mut bytes = size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut bytes),
        )
    };
    LookStamp { app: modified(path()), dock: modified(dock_settings_path()), dark: result.is_ok() && light == 0 }
}

pub fn read(stamp: LookStamp) -> Look {
    let text = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let settings = dock_settings_path().and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| text.parse::<toml::Table>().ok()).unwrap_or_default();
    parse(&serde_json::from_str(&text).unwrap_or(Value::Null), &settings, stamp.dark)
}

fn parse(v: &Value, settings: &toml::Table, dark: bool) -> Look {
    let enabled = |name| settings.get(name).and_then(toml::Value::as_bool).unwrap_or(false);
    let color = |name: &str, or: [f32; 4]| v["colors"][name].as_str().and_then(hex).unwrap_or(or);
    let glass = |name: &str, or: f32| v["glass"][name].as_f64().map_or(or, |n| n as f32);
    let d = LookParams::DEFAULT;
    let ink = if dark { [1.0, 1.0, 1.0, 0.94] } else { [0.0, 0.0, 0.0, 0.9] };
    Look {
        dark,
        solid: enabled("dock_opaque") || enabled("dock_performance"),
        adaptive: enabled("dock_adaptive_tone"),
        radius: settings.get("dock_corner_radius").and_then(toml::Value::as_integer)
            .unwrap_or(24).clamp(0, 48) as f32,
        language: Language::from_code(v["language"].as_str()),
        font: v["font"].as_str().unwrap_or("Segoe UI").to_string(),
        text: v["text_percent"].as_f64().unwrap_or(100.0).clamp(50.0, 200.0) as f32 / 100.0,
        glass: LookParams { frost: glass("frost", d.frost), tint: glass("tint", d.tint), refraction: glass("refraction", d.refraction), saturation: glass("saturation", d.saturation) },
        fill: if dark { [28.0 / 255.0, 28.0 / 255.0, 30.0 / 255.0, 1.0] } else { [245.0 / 255.0, 245.0 / 255.0, 247.0 / 255.0, 1.0] },
        ink,
        accent: color("accent", ink),
    }
}

/// `#RRGGBB` or `#RRGGBBAA`.
fn hex(s: &str) -> Option<[f32; 4]> {
    let s = s.strip_prefix('#').filter(|s| s.is_ascii() && (s.len() == 6 || s.len() == 8))?;
    let mut c = [1.0; 4];
    for (i, slot) in c.iter_mut().enumerate().take(s.len() / 2) {
        *slot = f32::from(u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?) / 255.0;
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_is_read_and_a_missing_or_odd_one_still_gives_something_to_draw() {
        let settings = toml::Table::new();
        let l = parse(&serde_json::json!({"theme":"black","language":"fr-FR","material":"solid","text_percent":125,"glass":{"frost":10}}), &settings, false);
        assert!(!l.dark && !l.solid && l.language == Language::French);
        let ko = parse(&serde_json::json!({"language":"ko-KR"}), &settings, false);
        assert_eq!(ko.language, Language::Korean);
        let pt = parse(&serde_json::json!({"language":"pt-BR"}), &settings, false);
        assert_eq!(pt.language, Language::PortugueseBrazil);
        assert_eq!((l.text, l.glass.frost, l.glass.tint), (1.25, 10.0, LookParams::DEFAULT.tint));
        assert_eq!(l.ink, [0.0, 0.0, 0.0, 0.9]);
        let none = parse(&Value::Null, &settings, true);
        assert!(none.dark && !none.solid && none.font == "Segoe UI");
        let solid = "dock_opaque = true".parse().unwrap();
        assert!(parse(&Value::Null, &solid, true).solid);
        assert_eq!((hex("#12"), hex("#GG0000"), hex("112233")), (None, None, None));
    }
}
