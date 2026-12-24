//! Built-in internet radio stations as ambient sources.
//!
//! Besides the YouTube collections and `local`, the active ambient source can be a radio
//! station: a live HTTP stream (Icecast/MP3). The engine plays it through the bundled `ffmpeg`
//! (decodes the stream to PCM, follows redirects, reconnects after dropouts) into the same
//! ambient sink as music, so ducking during the call to prayer works unchanged.
//!
//! The stations are built in (data, no download). A source is a radio station exactly if its id
//! starts with `radio:` and is listed in [`STATIONS`].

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

/// All built-in stations: SRF 1 + all 90s90s channels (mp3-128, from the official channel list
/// streams.90s90s.de). Order = display order.
pub const STATIONS: &[Station] = &[
    Station {
        id: "radio:srf1",
        name: "SRF 1",
        url: "http://stream.srg-ssr.ch/srgssr/srf1/mp3/128",
    },
    Station {
        id: "radio:90s90s-90s00s",
        name: "90s90s · 90s & 2000s",
        url: "https://streams.90s90s.de/90s00s/mp3-128/",
    },
    Station {
        id: "radio:90s90s-dab-national",
        name: "90s90s · DAB Simulcast",
        url: "https://streams.90s90s.de/dab-national/mp3-128/",
    },
    Station {
        id: "radio:90s90s-sommerhits",
        name: "90s90s · Sommerhits",
        url: "https://streams.90s90s.de/90s90s-sommerhits/mp3-128/",
    },
    Station {
        id: "radio:90s90s-pop",
        name: "90s90s · Pop",
        url: "https://streams.90s90s.de/pop/mp3-128/",
    },
    Station {
        id: "radio:90s90s-rock",
        name: "90s90s · Rock",
        url: "https://streams.90s90s.de/rock/mp3-128/",
    },
    Station {
        id: "radio:90s90s-grunge",
        name: "90s90s · Grunge",
        url: "https://streams.90s90s.de/grunge/mp3-128/",
    },
    Station {
        id: "radio:90s90s-britpop",
        name: "90s90s · Britpop",
        url: "https://streams.90s90s.de/britpop/mp3-128/",
    },
    Station {
        id: "radio:90s90s-boygroup",
        name: "90s90s · Boygroup",
        url: "https://streams.90s90s.de/boygroup/mp3-128/",
    },
    Station {
        id: "radio:90s90s-reggae",
        name: "90s90s · Reggae",
        url: "https://streams.90s90s.de/reggae/mp3-128/",
    },
    Station {
        id: "radio:90s90s-hiphop",
        name: "90s90s · HipHop",
        url: "https://streams.90s90s.de/hiphop/mp3-128/",
    },
    Station {
        id: "radio:90s90s-hiphop-german",
        name: "90s90s · HipHop German",
        url: "https://streams.90s90s.de/hiphop-german/mp3-128/",
    },
    Station {
        id: "radio:90s90s-rnb",
        name: "90s90s · R&B",
        url: "https://streams.90s90s.de/rnb/mp3-128/",
    },
    Station {
        id: "radio:90s90s-rnbballads",
        name: "90s90s · R&B Ballads",
        url: "https://streams.90s90s.de/rnbballads/mp3-128/",
    },
    Station {
        id: "radio:90s90s-eurodance",
        name: "90s90s · Eurodance",
        url: "https://streams.90s90s.de/eurodance/mp3-128/",
    },
    Station {
        id: "radio:90s90s-danceradio",
        name: "90s90s · Dance",
        url: "https://streams.90s90s.de/danceradio/mp3-128/",
    },
    Station {
        id: "radio:90s90s-house",
        name: "90s90s · House",
        url: "https://streams.90s90s.de/house/mp3-128/",
    },
    Station {
        id: "radio:90s90s-techno",
        name: "90s90s · Techno",
        url: "https://streams.90s90s.de/techno/mp3-128/",
    },
    Station {
        id: "radio:90s90s-technoessentials",
        name: "90s90s · Techno Essentials",
        url: "https://streams.90s90s.de/technoessentials/mp3-128/",
    },
    Station {
        id: "radio:90s90s-trance",
        name: "90s90s · Trance",
        url: "https://streams.90s90s.de/trance/mp3-128/",
    },
    Station {
        id: "radio:90s90s-rave",
        name: "90s90s · Rave",
        url: "https://streams.90s90s.de/RAVE/mp3-128/",
    },
    Station {
        id: "radio:90s90s-mayday",
        name: "90s90s · Mayday",
        url: "https://streams.90s90s.de/mayday/mp3-128/",
    },
    Station {
        id: "radio:90s90s-loveparade",
        name: "90s90s · Loveparade",
        url: "https://streams.90s90s.de/loveparade/mp3-128/",
    },
    Station {
        id: "radio:90s90s-inthemix",
        name: "90s90s · In The Mix",
        url: "https://streams.90s90s.de/inthemix/mp3-128/",
    },
    Station {
        id: "radio:90s90s-ibiza",
        name: "90s90s · Ibiza",
        url: "https://streams.90s90s.de/ibiza/mp3-128/",
    },
    Station {
        id: "radio:90s90s-chillout",
        name: "90s90s · Chillout",
        url: "https://streams.90s90s.de/chillout/mp3-128/",
    },
    Station {
        id: "radio:90s90s-dinnerparty",
        name: "90s90s · Dinnerparty",
        url: "https://streams.90s90s.de/dinnerparty/mp3-128/",
    },
    Station {
        id: "radio:90s90s-love",
        name: "90s90s · Love",
        url: "https://streams.90s90s.de/love/mp3-128/",
    },
    Station {
        id: "radio:90s90s-koenigboris",
        name: "90s90s · König Boris",
        url: "https://streams.90s90s.de/koenigboris/mp3-128/",
    },
    Station {
        id: "radio:90s90s-main",
        name: "90s90s · Main",
        url: "https://streams.90s90s.de/main/mp3-128/",
    },
    Station {
        id: "radio:90s90s-xmas",
        name: "90s90s · Christmas",
        url: "https://streams.90s90s.de/xmas/mp3-128/",
    },
    Station {
        id: "radio:90s90s-bawue",
        name: "90s90s · Baden-Württemberg",
        url: "https://streams.90s90s.de/bawue/mp3-128/",
    },
    Station {
        id: "radio:90s90s-hessen",
        name: "90s90s · Hessen",
        url: "https://streams.90s90s.de/hessen/mp3-128/",
    },
    Station {
        id: "radio:90s90s-nrw",
        name: "90s90s · NRW",
        url: "https://streams.90s90s.de/nrw/mp3-128/",
    },
    Station {
        id: "radio:90s90s-sachsenradio",
        name: "90s90s · Sachsen",
        url: "https://streams.90s90s.de/sachsenradio/mp3-128/",
    },
];

/// The station for a source id, if known.
pub fn station(source: &str) -> Option<&'static Station> {
    STATIONS.iter().find(|s| s.id == source)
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
        for s in STATIONS {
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
        }
        assert!(STATIONS.len() >= 35, "expected ≥35 stations");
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
