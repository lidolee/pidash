//! Built-in internet radio stations as ambient sources.
//!
//! Besides the YouTube collections and `local`, the active ambient source can be a radio
//! station: a live HTTP stream (Icecast/MP3). The engine plays it through the bundled `ffmpeg`
//! (decodes the stream to PCM, follows redirects, reconnects after dropouts) into the same
//! ambient sink as music, so ducking during the call to prayer works unchanged.
//!
//! The stations are built in (data, no download). A source is a radio station exactly if its id
//! starts with `radio:` and is listed in one of the [`GROUPS`].

mod nineties;
mod switzerland;

/// A built-in radio station.
pub struct Station {
    /// Value of the active source (`ambient_source`), e.g. `radio:srf1`.
    pub id: &'static str,
    /// Display name in the dashboard and player.
    pub name: &'static str,
    /// Stream URL. ffmpeg follows the 302 redirects (90s90s assigns a session token per
    /// connection; SRF redirects to a node).
    pub url: &'static str,
}

impl Station {
    const fn new(id: &'static str, name: &'static str, url: &'static str) -> Self {
        Self { id, name, url }
    }
}

/// Stations that the player lists under one heading.
pub struct Group {
    /// Key of the heading; its text is in the catalogs of the app (`radioGroups`).
    pub id: &'static str,
    /// Order = display order.
    pub stations: &'static [Station],
}

/// All built-in stations in their groups. Order = display order.
pub const GROUPS: &[Group] = &[
    Group {
        id: "switzerland",
        stations: switzerland::STATIONS,
    },
    Group {
        id: "nineties",
        stations: nineties::STATIONS,
    },
];

/// All built-in stations in display order.
pub fn stations() -> impl Iterator<Item = &'static Station> {
    GROUPS.iter().flat_map(|g| g.stations)
}

/// The station for a source id, if known.
pub fn station(source: &str) -> Option<&'static Station> {
    stations().find(|s| s.id == source)
}

/// Stream URL of a known radio station (used by the engine).
pub fn stream_url(source: &str) -> Option<&'static str> {
    station(source).map(|s| s.url)
}

/// Display name of a known radio station.
pub fn name_of(source: &str) -> Option<&'static str> {
    station(source).map(|s| s.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for s in stations() {
            assert!(
                s.id.starts_with("radio:"),
                "id without the radio: prefix: {}",
                s.id
            );
            assert!(seen.insert(s.id), "duplicate id: {}", s.id);
            assert!(!s.name.is_empty());
            assert!(
                s.url.starts_with("http://") || s.url.starts_with("https://"),
                "stream URL without http(s): {}",
                s.url
            );
            assert!(
                !s.url.contains(['?', '&']),
                "address that can expire: {}",
                s.url
            );
        }
        for g in GROUPS {
            assert!(!g.stations.is_empty(), "empty group: {}", g.id);
        }
    }

    #[test]
    fn lookup_works() {
        assert_eq!(
            stream_url("radio:srf1"),
            Some("http://stream.srg-ssr.ch/srgssr/srf1/mp3/128")
        );
        assert_eq!(name_of("radio:90s90s-reggae"), Some("90s90s · Reggae"));
        assert!(station("nasheed").is_none());
        assert!(station("radio:srf1").is_some());
    }
}
