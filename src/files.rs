//! Supported extensions, folder scanning and Explorer-style natural ordering.

use std::cmp::Ordering;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Video,
}

pub fn kind_of(path: &str) -> Option<Kind> {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" | "jif" | "jfi" | "png" | "bmp" | "ico" | "tif" | "tiff"
        | "gif" | "webp" | "heic" | "heif" | "avif" => Kind::Image,
        "webm" | "mp4" | "m4v" | "mov" => Kind::Video,
        _ => return None,
    })
}

/// Compare two strings the way Explorer does: digit runs compare numerically.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (0usize, 0usize);
    let ab = a.as_bytes();
    let bb = b.as_bytes();

    loop {
        match (ai < ab.len(), bi < bb.len()) {
            (false, false) => return Ordering::Equal,
            (false, true) => return Ordering::Less,
            (true, false) => return Ordering::Greater,
            _ => {}
        }

        let ca = ab[ai];
        let cb = bb[bi];

        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let (a_start, b_start) = (ai, bi);
            while ai < ab.len() && ab[ai].is_ascii_digit() {
                ai += 1;
            }
            while bi < bb.len() && bb[bi].is_ascii_digit() {
                bi += 1;
            }
            let an = &a[a_start..ai];
            let bn = &b[b_start..bi];
            let at = an.trim_start_matches('0');
            let bt = bn.trim_start_matches('0');
            let ord = at.len().cmp(&bt.len()).then_with(|| at.cmp(bt));
            if ord != Ordering::Equal {
                return ord;
            }
            // Same value, fewer leading zeros first.
            let ord = an.len().cmp(&bn.len());
            if ord != Ordering::Equal {
                return ord;
            }
            continue;
        }

        let (la, lb) = (lower(ca), lower(cb));
        if la != lb {
            return la.cmp(&lb);
        }
        ai += 1;
        bi += 1;
    }
}

fn lower(c: u8) -> u8 {
    if c.is_ascii_uppercase() {
        c + 32
    } else {
        c
    }
}

/// All viewable files in `dir`, naturally sorted.
pub fn scan(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let s = path.to_str()?.to_string();
            if kind_of(&s).is_some() {
                Some(s)
            } else {
                None
            }
        })
        .collect();
    out.sort_by(|a, b| natural_cmp(a, b));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["file10.png", "file2.png", "file1.png"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["file1.png", "file2.png", "file10.png"]);
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_of("a.JPG"), Some(Kind::Image));
        assert_eq!(kind_of("a.webm"), Some(Kind::Video));
        assert_eq!(kind_of("a.txt"), None);
    }
}
