//! Window geometry persisted in the same cache file the older viewers used.

use std::path::PathBuf;

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub maximized: bool,
    /// The one-time silent install (copy + "Open with" registration) has run.
    pub setup_done: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            x: 120,
            y: 90,
            w: 900,
            h: 620,
            maximized: false,
            setup_done: false,
        }
    }
}

pub fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    let dir = PathBuf::from(base).join("obo").join("opv");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("cache.opvs"))
}

pub fn load() -> Settings {
    let mut s = Settings::default();
    let Some(path) = settings_path() else {
        return s;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return s;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "t" => {
                let parts: Vec<i32> = value
                    .split(',')
                    .filter_map(|p| p.trim().parse().ok())
                    .collect();
                if parts.len() == 4 {
                    s.x = parts[0];
                    s.y = parts[1];
                    s.w = parts[2];
                    s.h = parts[3];
                }
            }
            "w" => s.maximized = value.trim() == "1",
            "p" => s.setup_done = value.trim() == "1",
            _ => {}
        }
    }
    s.w = s.w.max(240);
    s.h = s.h.max(160);
    s
}

pub fn save(s: Settings) {
    let Some(path) = settings_path() else {
        return;
    };
    let text = format!(
        "t={},{},{},{}\nw={}\np={}\n",
        s.x,
        s.y,
        s.w,
        s.h,
        if s.maximized { 1 } else { 0 },
        if s.setup_done { 1 } else { 0 }
    );
    let _ = std::fs::write(path, text);
}
