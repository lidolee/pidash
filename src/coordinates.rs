//! Coordinates as people copy them from anywhere: "47.377, 8.542", "47,377 8,542",
//! "N 47.377 E 8.542", "47°22'37\"N 8°32'30\"E". Latitude first, unless the letters say
//! otherwise.

use crate::config::{LAT_RANGE, LON_RANGE};

/// `None`: this is a name (or not a place on Earth).
pub fn parse(text: &str) -> Option<(f64, f64)> {
    // East is "Ost" in German, hence O.
    let text = text.to_uppercase().replace('−', "-").replace('O', "E");
    let text = decimal_points(&text);
    let signs = "NSEW.-+°º'’′\"”″";
    let known = |c: char| c.is_ascii_digit() || c.is_whitespace() || signs.contains(c);
    if !text.chars().all(known) || !text.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let sides: Vec<_> = text
        .char_indices()
        .filter(|(_, c)| "NSEW".contains(*c))
        .collect();
    let (a, b) = match sides[..] {
        [] => {
            let n = numbers(&text)?;
            if !matches!(n.len(), 2 | 4 | 6) {
                return None;
            }
            let (a, b) = n.split_at(n.len() / 2);
            (degrees(a, None)?, degrees(b, None)?)
        }
        [(i, first), (j, second)] => {
            let cut = if text.starts_with(first) { j } else { i + 1 };
            let part = |t: &str, side| degrees(&numbers(&t.replace(side, " "))?, Some(side));
            let (a, b) = (part(&text[..cut], first)?, part(&text[cut..], second)?);
            match ("NS".contains(first), "NS".contains(second)) {
                (true, false) => (a, b),
                (false, true) => (b, a),
                _ => return None,
            }
        }
        _ => return None,
    };
    let within = |v: f64, (lo, hi): (f64, f64)| (lo..=hi).contains(&v);
    let ok = within(a, LAT_RANGE) && within(b, LON_RANGE) && (a, b) != (0.0, 0.0);
    ok.then_some((a, b))
}

/// A decimal comma becomes a point, any other comma a gap. If there is a point already, or just
/// one comma and no other separator ("47,8"), the comma separates.
fn decimal_points(text: &str) -> String {
    let chars: Vec<_> = text.trim().chars().collect();
    let digit = |i: usize| chars.get(i).is_some_and(char::is_ascii_digit);
    let inner = |i: usize| chars[i] == ',' && i > 0 && digit(i - 1) && digit(i + 1);
    let count = (0..chars.len()).filter(|&i| inner(i)).count();
    let parted = chars.iter().any(|c| c.is_whitespace() || ";/".contains(*c));
    let decimal = !text.contains('.') && (count > 1 || parted);
    let mut nth = 0;
    let swap = |(i, &c): (usize, &char)| {
        nth += usize::from(inner(i));
        match c {
            // "47,377,8,542": the middle one separates.
            ',' if decimal && inner(i) && (parted || nth != 2) => '.',
            ',' | ';' | '/' => ' ',
            c => c,
        }
    };
    chars.iter().enumerate().map(swap).collect()
}

/// All numbers; the signs for degrees, minutes and seconds separate them.
fn numbers(text: &str) -> Option<Vec<f64>> {
    let parts = text.split(|c: char| !(c.is_ascii_digit() || ".-+".contains(c)));
    let parts = parts.filter(|p| !p.is_empty());
    parts.map(|p| p.parse().ok()).collect()
}

/// Degrees, minutes and seconds as one number with six decimals (about 10 cm).
fn degrees(n: &[f64], side: Option<char>) -> Option<f64> {
    let (&d, rest) = n.split_first()?;
    if rest.len() > 2 || rest.iter().any(|v| !(0.0..60.0).contains(v)) {
        return None;
    }
    let small = rest.iter().rev().fold(0.0, |sum, v| (sum + v) / 60.0);
    let negative = d.is_sign_negative() || matches!(side, Some('S' | 'W'));
    let v = ((d.abs() + small) * 1e6).round() / 1e6;
    Some(if negative { -v } else { v })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_notations() {
        for t in [
            "47.377, 8.542",
            "47.377,8.542",
            " 47.377 8.542 ",
            "47,377 8,542",
            "47,377, 8,542",
            "47,377; 8,542",
            "47,377,8,542",
            "47.377 / 8.542",
            "N 47.377 E 8.542",
            "47.377° N, 8.542° E",
            "47.377N 8.542O",
            "8.542 E, 47.377 N",
            "+47.377 +8.542",
        ] {
            assert_eq!(parse(t), Some((47.377, 8.542)), "{t}");
        }
        let exact = Some((47.376944, 8.541667));
        assert_eq!(parse("47°22'37\"N 08°32'30\"E"), exact);
        assert_eq!(parse("47° 22′ 37″ n, 8° 32′ 30″ o"), exact);
        assert_eq!(parse("47 22 37 8 32 30"), exact);
        for (t, want) in [
            ("-6.2, 106.8", (-6.2, 106.8)),
            ("−6.2 106.8", (-6.2, 106.8)),
            ("6.2 S 106.8 E", (-6.2, 106.8)),
            ("33.45S, 70.66W", (-33.45, -70.66)),
            ("47,8", (47.0, 8.0)),
            ("47, 8", (47.0, 8.0)),
            ("47,5 8", (47.5, 8.0)),
        ] {
            assert_eq!(parse(t), Some(want), "{t}");
        }
    }

    #[test]
    fn names_and_nonsense_are_rejected() {
        for t in [
            "",
            "Bern",
            "Oensingen",
            "SW",
            "8001",
            "8001 Zurich",
            "47,377° N",
            "91, 8",
            "47, 181",
            "0, 0",
            "47.1.1, 8",
            "1 2 3",
            "47 N 8 N",
            "47 N 8 E 9 E",
            "47 61 8 1",
            "- -",
            "4-7 8",
        ] {
            assert_eq!(parse(t), None, "{t}");
        }
    }
}
