//! Window geometry persisted in the same cache file the older viewers used.

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Settings {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub maximized: bool,
    /// The silent install (copy + "Open with" registration) has succeeded at
    /// least once. It is retried on launch if the install is missing again.
    pub setup_done: bool,
    /// The user removed it with `--uninstall`; never install again on launch.
    pub opted_out: bool,
    /// Version of the viewer that ran last, empty on a fresh profile. Used to
    /// announce an update once the first time a newer build starts.
    pub seen_version: String,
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
            opted_out: false,
            seen_version: String::new(),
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
            // v: version string of the build that ran last.
            "v" => s.seen_version = value.trim().to_string(),
            // p: 0 = never set up, 1 = installed, 2 = removed by the user.
            "p" => match value.trim() {
                "1" => s.setup_done = true,
                "2" => s.opted_out = true,
                _ => {}
            },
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
        "t={},{},{},{}\nw={}\np={}\nv={}\n",
        s.x,
        s.y,
        s.w,
        s.h,
        if s.maximized { 1 } else { 0 },
        if s.opted_out {
            2
        } else if s.setup_done {
            1
        } else {
            0
        },
        s.seen_version
    );
    let _ = std::fs::write(path, text);
}
