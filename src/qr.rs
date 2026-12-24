//! QR codes: as a path for an SVG on the display and as text for the terminal.

use qrcodegen::{QrCode, QrCodeEcc};
use serde::Serialize;

/// Quiet zone around the code; many cameras do not find it without one.
const QUIET: i32 = 4;

/// Square with edge length `size`; `path` fills the dark modules. The page leaves the quiet
/// zone free, so that the code can be aligned with its edge.
#[derive(Serialize)]
pub(crate) struct Drawing {
    size: i32,
    path: String,
}

fn encode(text: &str) -> Option<QrCode> {
    QrCode::encode_text(text, QrCodeEcc::Medium).ok()
}

pub(crate) fn drawing(text: &str) -> Option<Drawing> {
    let qr = encode(text)?;
    let mut path = String::new();
    for y in 0..qr.size() {
        for x in (0..qr.size()).filter(|&x| qr.get_module(x, y)) {
            path += &format!("M{},{}h1v1h-1z", x, y);
        }
    }
    let size = qr.size();
    Some(Drawing { size, path })
}

/// Two modules per character. The light ones are filled, since terminals are mostly dark.
pub(crate) fn terminal(text: &str) -> Option<String> {
    let qr = encode(text)?;
    let light = |x, y| !qr.get_module(x, y); // outside is light
    let all = -QUIET..qr.size() + QUIET;
    let line = |y| {
        let cell = |x| match (light(x, y), light(x, y + 1)) {
            (true, true) => '█',
            (true, false) => '▀',
            (false, true) => '▄',
            (false, false) => ' ',
        };
        all.clone().map(cell).chain(['\n']).collect::<String>()
    };
    Some(all.clone().step_by(2).map(line).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_and_text_show_the_same_code() {
        let text = "http://192.168.1.20/login#code=01234567";
        let (d, t) = (drawing(text).unwrap(), terminal(text).unwrap());
        let rows: Vec<Vec<char>> = t.lines().map(|l| l.chars().collect()).collect();
        assert!(rows
            .iter()
            .all(|r| r.len() == (d.size + 2 * QUIET) as usize));
        let mut dark = 0;
        for (y, x) in (0..d.size).flat_map(|y| (0..d.size).map(move |x| (y, x))) {
            let (row, col) = ((y + QUIET) as usize, (x + QUIET) as usize);
            let c = rows[row / 2][col];
            let filled = c == '█' || c == if row % 2 == 0 { '▀' } else { '▄' };
            assert_eq!(d.path.contains(&format!("M{x},{y}h")), !filled, "{x},{y}");
            dark += usize::from(!filled);
        }
        assert!(dark > 200);
        assert!(drawing(&"x".repeat(5000)).is_none(), "too long");
    }
}
