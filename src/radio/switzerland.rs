//! Swiss stations: the public broadcaster SRG SSR in all four languages, then the private and
//! community stations by region. Every address was played with the bundled `ffmpeg` before it was
//! added. Addresses with a session token or a player ID do not belong here, they expire.

use super::Station;

pub(super) const STATIONS: &[Station] = &[
    Station::new(
        "radio:srf1",
        "SRF 1",
        "http://stream.srg-ssr.ch/srgssr/srf1/mp3/128",
    ),
    Station::new(
        "radio:ch-srf2",
        "SRF 2 Kultur",
        "https://stream.srg-ssr.ch/srgssr/srf2/mp3/128",
    ),
    Station::new(
        "radio:ch-srf3",
        "SRF 3",
        "https://stream.srg-ssr.ch/srgssr/srf3/mp3/128",
    ),
    Station::new(
        "radio:ch-srf4news",
        "SRF 4 News",
        "https://stream.srg-ssr.ch/srgssr/srf4news/mp3/128",
    ),
    Station::new(
        "radio:ch-srfvirus",
        "SRF Virus",
        "https://stream.srg-ssr.ch/srgssr/srfvirus/mp3/128",
    ),
    Station::new(
        "radio:ch-srfmusikwelle",
        "SRF Musikwelle",
        "https://stream.srg-ssr.ch/srgssr/srfmw/mp3/128",
    ),
    Station::new(
        "radio:ch-swisspop",
        "Radio Swiss Pop",
        "https://stream.srg-ssr.ch/srgssr/rsp/mp3/128",
    ),
    Station::new(
        "radio:ch-swissclassic",
        "Radio Swiss Classic",
        "https://stream.srg-ssr.ch/srgssr/rsc_de/mp3/128",
    ),
    Station::new(
        "radio:ch-swissjazz",
        "Radio Swiss Jazz",
        "https://stream.srg-ssr.ch/srgssr/rsj/mp3/128",
    ),
    Station::new(
        "radio:ch-rtr",
        "Radio RTR",
        "https://stream.srg-ssr.ch/m/rr/mp3_128",
    ),
    Station::new(
        "radio:ch-rts-la1ere",
        "RTS La Première",
        "https://stream.srg-ssr.ch/srgssr/la-1ere/mp3/128",
    ),
    Station::new(
        "radio:ch-rts-espace2",
        "RTS Espace 2",
        "https://stream.srg-ssr.ch/srgssr/espace-2/mp3/128",
    ),
    Station::new(
        "radio:ch-rts-couleur3",
        "RTS Couleur 3",
        "https://stream.srg-ssr.ch/srgssr/couleur3/mp3/128",
    ),
    Station::new(
        "radio:ch-rts-option",
        "RTS Option Musique",
        "https://stream.srg-ssr.ch/srgssr/option-musique/mp3/128",
    ),
    Station::new(
        "radio:ch-rsi-uno",
        "RSI Rete Uno",
        "https://stream.srg-ssr.ch/m/reteuno/mp3_128",
    ),
    Station::new(
        "radio:ch-rsi-due",
        "RSI Rete Due",
        "https://stream.srg-ssr.ch/m/retedue/mp3_128",
    ),
    Station::new(
        "radio:ch-rsi-tre",
        "RSI Rete Tre",
        "https://stream.srg-ssr.ch/m/retetre/mp3_128",
    ),
    Station::new(
        "radio:ch-radio24",
        "Radio 24",
        "https://stream.streambase.ch/radio24/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-radio1",
        "Radio 1",
        "https://stream.radio1.ch/128k.m3u",
    ),
    Station::new(
        "radio:ch-energy-zuerich",
        "Energy Zürich",
        "https://energyzuerich.ice.infomaniak.ch/energyzuerich-high.mp3",
    ),
    Station::new(
        "radio:ch-energy-bern",
        "Energy Bern",
        "https://energybern.ice.infomaniak.ch/energybern-high.mp3",
    ),
    Station::new(
        "radio:ch-energy-basel",
        "Energy Basel",
        "https://energybasel.ice.infomaniak.ch/energybasel-high.mp3",
    ),
    Station::new(
        "radio:ch-zuerisee",
        "Radio Zürisee",
        "https://mp3.radio.ch/radiozuerisee128k",
    ),
    Station::new(
        "radio:ch-top",
        "Radio Top",
        "http://icecast.radiotop.ch/radiotop_128",
    ),
    Station::new(
        "radio:ch-stadtfilter",
        "Radio Stadtfilter",
        "https://streamer1.stadtfilter.net/stadtfilter.mp3",
    ),
    Station::new(
        "radio:ch-lora",
        "Radio LoRa",
        "https://lora.ice.infomaniak.ch/lora.mp3",
    ),
    Station::new("radio:ch-gdsfm", "GDS.FM", "https://live.gds.fm/main.mp3"),
    Station::new(
        "radio:ch-my105",
        "my105",
        "https://stream01.my105.ch/my105allthehits.mp3",
    ),
    Station::new(
        "radio:ch-fm1",
        "Radio FM1",
        "https://stream.streambase.ch/radiofm1/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-toxicfm",
        "toxic.fm",
        "https://toxicfm.ice.infomaniak.ch/toxicfm-128.mp3",
    ),
    Station::new(
        "radio:ch-munot",
        "Radio Munot",
        "https://munot.ch-central-4.streaming.deliver.media/munot_mp3_128",
    ),
    Station::new(
        "radio:ch-rasa",
        "Radio Rasa",
        "https://radio.upstream-cloud.ch/radiorasa-128.mp3",
    ),
    Station::new(
        "radio:ch-argovia",
        "Radio Argovia",
        "https://stream.streambase.ch/argovia/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-kanalk",
        "Kanal K",
        "https://play.kanalk.ch/kanalk/mp3-192/webstream",
    ),
    Station::new(
        "radio:ch-radio32",
        "Radio 32",
        "https://stream.streambase.ch/radio32/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-basilisk",
        "Radio Basilisk",
        "https://radiobasilisk-64.ice.infomaniak.ch/radiobasilisk-64-128-2.mp3",
    ),
    Station::new(
        "radio:ch-radiox",
        "Radio X",
        "http://mp3.radiox.ch:8000/standard.mp3",
    ),
    Station::new(
        "radio:ch-bern1",
        "Radio BERN1",
        "https://stream.streambase.ch/radiobern1/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-rabe",
        "Radio RaBe",
        "http://stream.rabe.ch/livestream/rabe-mid.mp3",
    ),
    Station::new(
        "radio:ch-beo",
        "Radio BeO",
        "http://stream11.radiobeo.ch:8000/radiobeo.mp3",
    ),
    Station::new(
        "radio:ch-neo1",
        "neo1",
        "https://neo1.ice.infomaniak.ch/neo1.mp3",
    ),
    Station::new(
        "radio:ch-central",
        "Radio Central",
        "https://stream.streambase.ch/rcentral/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-sunshine",
        "Sunshine Radio",
        "https://stream.streambase.ch/rsunshine/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-pilatus",
        "Radio Pilatus",
        "https://stream.streambase.ch/radiopilatus/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-3fach",
        "Radio 3FACH",
        "https://stream01.3fach.ch/live",
    ),
    Station::new(
        "radio:ch-tell",
        "Radio Tell",
        "http://stream.radiotell.ch/radiotell.mp3",
    ),
    Station::new(
        "radio:ch-eviva",
        "Radio Eviva",
        "https://stream.streambase.ch/reviva/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-melody",
        "Radio Melody",
        "https://chmedia.streamabc.net/79-rm-mp3-192-7754268",
    ),
    Station::new(
        "radio:ch-flashback",
        "Flashback FM",
        "http://flashback.streambase.ch/001",
    ),
    Station::new(
        "radio:ch-virgin",
        "Virgin Radio Switzerland",
        "https://stream.streambase.ch/vrock/mp3-192/direct/",
    ),
    Station::new(
        "radio:ch-goat",
        "GOAT Radio",
        "https://www.digris.ch/stream/897a2939-b6db-42c6-8760-28908bcf8b25",
    ),
    Station::new(
        "radio:ch-suedostschweiz",
        "Radio Südostschweiz",
        "https://somedia-1.streaming.deliver.media/rso_mp3_128",
    ),
    Station::new(
        "radio:ch-grischa",
        "Radio Grischa",
        "https://somedia-1.streaming.deliver.media/radiogrischa_mp3_128",
    ),
    Station::new(
        "radio:ch-radiofr-de",
        "RadioFr. Freiburg",
        "https://radiofreiburg.ice.infomaniak.ch/radiofreiburg-high.mp3",
    ),
    Station::new(
        "radio:ch-radiofr-fr",
        "RadioFr. Fribourg",
        "https://radiofribourg.ice.infomaniak.ch/radiofribourg-high.mp3",
    ),
    Station::new(
        "radio:ch-lfm",
        "LFM",
        "https://lausannefm.ice.infomaniak.ch/lausannefm-high.mp3",
    ),
    Station::new(
        "radio:ch-onefm",
        "One FM",
        "https://onefm.ice.infomaniak.ch/onefm-high.mp3",
    ),
    Station::new(
        "radio:ch-rouge",
        "Rouge FM",
        "https://rougefm.ice.infomaniak.ch/rougefm-high.aac",
    ),
    Station::new(
        "radio:ch-radiolac",
        "Radio Lac",
        "https://radiolac.ice.infomaniak.ch/radiolac-high.mp3",
    ),
    Station::new(
        "radio:ch-vostok",
        "Radio Vostok",
        "https://radiovostok.ice.infomaniak.ch/radiovostok.aac",
    ),
    Station::new(
        "radio:ch-wrs",
        "World Radio Switzerland",
        "https://uksouth.streaming.broadcast.radio:10290/wrs",
    ),
    Station::new(
        "radio:ch-rhone",
        "Rhône FM",
        "https://rhonefm.ice.infomaniak.ch/rhonefm-high.mp3",
    ),
    Station::new(
        "radio:ch-chablais",
        "Radio Chablais",
        "https://radiochablais.ice.infomaniak.ch/radiochablais-high.mp3",
    ),
    Station::new(
        "radio:ch-rtn",
        "RTN",
        "https://rtn.ice.infomaniak.ch/rtn-high.mp3",
    ),
    Station::new(
        "radio:ch-rfj",
        "RFJ",
        "https://rfj.ice.infomaniak.ch/rfj-high.mp3",
    ),
    Station::new(
        "radio:ch-rjb",
        "RJB",
        "https://rjb.ice.infomaniak.ch/rjb-high.mp3",
    ),
    Station::new(
        "radio:ch-nordvaudois",
        "Radio Nord Vaudois",
        "https://rnvradionordvaudois.ice.infomaniak.ch/rnvradionordvaudois-128.mp3",
    ),
    Station::new(
        "radio:ch-frequence-banane",
        "Fréquence Banane",
        "https://player.frequencebanane.ch/fb_192",
    ),
    Station::new(
        "radio:ch-ticino",
        "Radio Ticino",
        "https://streaming.smartradio.ch:8502/stream",
    ),
    Station::new(
        "radio:ch-swissgroove",
        "SwissGroove",
        "https://relay1.swissgroove.ch/",
    ),
    Station::new(
        "radio:ch-country",
        "Country Radio Switzerland",
        "https://countryradioswitzerland.ice.infomaniak.ch/crs-128.mp3",
    ),
    Station::new(
        "radio:ch-gloria",
        "Radio Gloria",
        "https://ch-be06-ice.dmd2streaming.com/radiogloria_lo",
    ),
    Station::new(
        "radio:ch-maria",
        "Radio Maria",
        "https://digris.streamabc.net/108-9qbw7nzx-mp3-320-7520859",
    ),
    Station::new("radio:ch-diis", "diis Radio", "https://stream2.diis.ch/"),
];
