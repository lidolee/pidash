//! The country someone searches from, by time zone: the phone tells its zone without asking, and
//! the table of the system says which country it belongs to.

use std::sync::OnceLock;

const TABLE: &str = "/usr/share/zoneinfo/zone.tab";

/// ISO 3166-1 code for a zone such as "Europe/Zurich". `None` = unknown zone, or no table on this
/// device: the search then has no country it prefers.
pub fn of_zone(zone: &str) -> Option<&'static str> {
    static FILE: OnceLock<String> = OnceLock::new();
    let table = FILE.get_or_init(|| {
        std::fs::read_to_string(TABLE).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "{TABLE} is missing (package tzdata): the place search prefers no country");
            String::new()
        })
    });
    find(table, zone)
}

/// Lines are `code <tab> coordinates <tab> zone [<tab> comment]`, comments start with `#`.
fn find<'a>(table: &'a str, zone: &str) -> Option<&'a str> {
    table.lines().find_map(|line| {
        let mut fields = line.split('\t');
        let code = fields.next().filter(|c| is_code(c))?;
        (fields.nth(1)? == zone).then_some(code)
    })
}

/// The code goes into an address, so nothing else may pass.
fn is_code(text: &str) -> bool {
    text.len() == 2 && text.bytes().all(|b| b.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_belongs_to_a_country() {
        let table = "# comment\tx\tEurope/Zurich\n\
                     CH\t+4723+00832\tEurope/Zurich\n\
                     DE\t+5230+01322\tEurope/Berlin\tmost of Germany\n\
                     C&\t+0000+00000\tBad/Code\n\
                     XX\n";
        for (zone, code) in [
            ("Europe/Zurich", Some("CH")),
            ("Europe/Berlin", Some("DE")),
            ("Bad/Code", None),
            ("Mars/Olympus", None),
            ("", None),
        ] {
            assert_eq!(find(table, zone), code, "{zone}");
        }
        assert_eq!(find("", "Europe/Zurich"), None, "no table on this device");
    }
}
