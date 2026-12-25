//! How people write a place, and what the provider can find: it matches the beginning of a name,
//! letter by letter, and knows neither "8400 Winterthur" nor "Zuerich".

/// The part to search for, and the postcode if one stands next to a name. A postcode alone is
/// searched for itself.
pub fn needle(text: &str) -> (String, Option<String>) {
    // "Winterthur (ZH)"
    let text = text.split('(').next().unwrap_or_default().trim();
    // "CH-8400"
    let postcode = |word: &str| -> Option<String> {
        let digits =
            word.split_once('-').map_or(
                word,
                |(country, rest)| {
                    if country.len() <= 2 {
                        rest
                    } else {
                        word
                    }
                },
            );
        is_postcode(digits).then(|| digits.to_string())
    };
    let words: Vec<_> = text.split_whitespace().collect();
    let Some(code) = words.iter().find_map(|w| postcode(w)) else {
        return (words.join(" "), None);
    };
    let name: Vec<_> = words
        .into_iter()
        .filter(|w| postcode(w).is_none())
        .collect();
    match name.join(" ") {
        name if name.chars().count() > 2 => (name, Some(code)),
        _ => (code, None),
    }
}

pub fn is_postcode(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Other ways to write the same name: umlauts typed as two letters, "St." and "S." in full.
pub fn variants(name: &str) -> Vec<String> {
    let mut all = Vec::new();
    let umlauts = [
        ("ae", "ä"),
        ("oe", "ö"),
        ("ue", "ü"),
        ("Ae", "Ä"),
        ("Oe", "Ö"),
        ("Ue", "Ü"),
    ];
    all.push(
        umlauts
            .iter()
            .fold(name.into(), |n: String, (two, one)| n.replace(two, one)),
    );
    if let Some((first, rest)) = name.split_once([' ', '.']) {
        let rest = rest.trim_start();
        match first.to_lowercase().as_str() {
            "st" => all.push(format!("Sankt {rest}")),
            "s" => all.push(format!("San {rest}")),
            _ => {}
        }
    }
    all.retain(|v| v != name);
    all
}

/// Only letters and digits, lower case and without accents: "San Gallo" is "sangallo".
pub fn folded(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' | 'ı' => out.push('i'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'ç' | 'ć' | 'č' => out.push('c'),
            'ğ' => out.push('g'),
            'ñ' | 'ń' => out.push('n'),
            'ş' | 'š' | 'ś' => out.push('s'),
            'ž' | 'ż' | 'ź' => out.push('z'),
            'ß' => out.push_str("ss"),
            c if c.is_alphanumeric() => out.push(c),
            _ => {}
        }
    }
    out
}

/// Is it the same name with a slip of the finger? One wrong letter, in long names two.
pub fn similar(a: &str, b: &str) -> bool {
    let (a, b): (Vec<_>, Vec<_>) = (folded(a).chars().collect(), folded(b).chars().collect());
    let allowed = if a.len() < 8 { 1 } else { 2 };
    a.len().abs_diff(b.len()) <= allowed && distance(&a, &b) <= allowed
}

/// Letters to add, drop, replace or swap with their neighbour (optimal string alignment), row by
/// row.
fn distance(a: &[char], b: &[char]) -> usize {
    // `row` is the current one, `above` the one before it, `over` the one before that.
    let mut over = Vec::new();
    let mut above: Vec<_> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let replaced = above[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut least = replaced.min(row[j - 1] + 1).min(above[j] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                least = least.min(over[j - 2] + 1);
            }
            row.push(least);
        }
        over = std::mem::replace(&mut above, row);
    }
    above[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_postcode_is_told_apart_from_the_name() {
        for (typed, searched, code) in [
            ("8400 Winterthur", "Winterthur", "8400"),
            ("Lugano 6900", "Lugano", "6900"),
            ("2300 La Chaux-de-Fonds", "La Chaux-de-Fonds", "2300"),
            ("Winterthur (ZH)", "Winterthur", ""),
            ("CH-8400 Winterthur", "Winterthur", "8400"),
            ("CH-8400", "8400", ""),
            ("CH 8400", "8400", ""),
            ("8400", "8400", ""),
            ("San  Gallo", "San Gallo", ""),
            ("Yverdon-les-Bains", "Yverdon-les-Bains", ""),
            ("(", "", ""),
        ] {
            let code = (!code.is_empty()).then(|| code.to_string());
            assert_eq!(needle(typed), (searched.into(), code), "{typed}");
        }
    }

    #[test]
    fn umlauts_and_saints_have_other_spellings() {
        for (typed, other) in [
            ("Zuerich", &["Zürich"][..]),
            ("Goeschenen", &["Göschenen"]),
            ("St. Gallen", &["Sankt Gallen"]),
            ("st gallen", &["Sankt gallen"]),
            ("S. Gallo", &["San Gallo"]),
            ("Bern", &[]),
        ] {
            assert_eq!(variants(typed), other, "{typed}");
        }
    }

    #[test]
    fn names_are_compared_without_accents_and_spaces() {
        assert_eq!(folded("Genève"), "geneve");
        assert_eq!(folded("SAN GALLO"), "sangallo");
        assert_eq!(folded("Çorlu-Straße"), "corlustrasse");
        assert_eq!(folded("القاهرة"), "القاهرة");
    }

    #[test]
    fn a_slip_of_the_finger_is_forgiven() {
        for (typed, name, same) in [
            ("Wintertur", "Winterthur", true),
            ("Zurico", "Zurigo", true),
            ("sangallo", "San Gallo", true),
            ("Losana", "Losanna", true),
            ("Belinzonna", "Bellinzona", true),
            ("Lugnao", "Lugano", true),
            ("Lgunao", "Lugano", false),
            ("Berna", "Baden", false),
            ("Wintertur", "Winterberg", false),
            ("", "Uri", false),
        ] {
            assert_eq!(similar(typed, name), same, "{typed} {name}");
        }
    }
}
