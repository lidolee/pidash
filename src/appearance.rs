//! Settings → Appearance: one font for the app, one for the wall displays, and the color of the
//! app ([`Accent`]).
//! Pages already name it in their HTML ([`page_html`]) so the wrong one never flashes while
//! loading; open pages switch on `event: appearance` (see [`crate::live`]).
//! scripts/build-fonts.py builds the files and stylesheets in `web/fonts/`.

use std::borrow::Cow;
use std::path::Path;

use serde::Serialize;

use crate::db::{self, Db};

/// Id (= stylesheet `/fonts/<id>.css`) and the files a page preloads: those of the app and those
/// of the wall, which always shows Arabic text as well.
pub(crate) struct Font {
    pub id: &'static str,
    pub app: &'static [&'static str],
    pub screens: &'static [&'static str],
}

pub(crate) static FONTS: &[Font] = &[
    Font {
        id: APP,
        app: &["pui-400", "pui-700"],
        screens: &["pui-500", "pui-700", "Alexandria-Arabic"],
    },
    Font {
        id: "alexandria",
        app: &["Alexandria-Latin"],
        screens: &["Alexandria-Latin", "Alexandria-Arabic"],
    },
    Font {
        id: "estedad",
        app: &["Estedad-Latin"],
        screens: &["Estedad-Latin", "Estedad-Arabic"],
    },
    Font {
        id: "google-sans",
        app: &["GoogleSans-Latin"],
        screens: &["GoogleSans-Latin", "GoogleSans-Arabic"],
    },
    Font {
        id: "rubik",
        app: &["Rubik-Latin"],
        screens: &["Rubik-Latin", "Rubik-Arabic"],
    },
    Font {
        id: "ibm-plex-sans-arabic",
        app: &["IBMPlexSansArabic-Regular", "IBMPlexSansArabic-Bold"],
        screens: &["IBMPlexSansArabic-Medium", "IBMPlexSansArabic-Bold"],
    },
    Font {
        id: "almarai",
        app: &["Almarai-Regular-Latin", "Almarai-Bold-Latin"],
        screens: &[
            "Almarai-Regular-Latin",
            "Almarai-Regular-Arabic",
            "Almarai-Bold-Latin",
        ],
    },
    Font {
        id: "fustat",
        app: &["Fustat-Latin"],
        screens: &["Fustat-Latin", "Fustat-Arabic"],
    },
    Font {
        id: "onest",
        app: &["Onest-Latin"],
        screens: &["Onest-Latin", "Alexandria-Arabic"],
    },
    Font {
        id: "geist",
        app: &["Geist-Latin"],
        screens: &["Geist-Latin", "Alexandria-Arabic"],
    },
    Font {
        id: "figtree",
        app: &["Figtree-Latin"],
        screens: &["Figtree-Latin", "Alexandria-Arabic"],
    },
];

const APP: &str = "system";
/// Default of the wall displays, hard-wired in index.html and dashboard.css. It is a commercial
/// font (package pidash-font-rleud) and not on every device; without it, [`FREE`] applies.
pub(crate) const RLEUD: &str = "rleud";
const FREE: &str = "google-sans";

pub(crate) fn screens_default() -> &'static str {
    default_in(Path::new(crate::env_config::global().fonts_dir()))
}

fn default_in(fonts: &Path) -> &'static str {
    if fonts.join("Rleud-Medium.woff2").is_file() {
        RLEUD
    } else {
        FREE
    }
}

pub(crate) const KV_APP: &str = "font_app";
pub(crate) const KV_SCREENS: &str = "font_screens";
pub(crate) const KV_ACCENT: &str = "accent";

/// The color of buttons, switches and markings in the app (`#rrggbb`); empty = the anthracite of
/// settings.css. That file makes any color readable in both themes.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Accent(Option<u32>);

impl std::str::FromStr for Accent {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        if s.is_empty() {
            return Ok(Self(None));
        }
        let hex = s.strip_prefix('#').filter(|h| h.len() == 6).ok_or(())?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(());
        }
        u32::from_str_radix(hex, 16)
            .map(|c| Self(Some(c)))
            .map_err(|_| ())
    }
}

impl std::fmt::Display for Accent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.map_or(Ok(()), |c| write!(f, "#{c:06x}"))
    }
}

impl Serialize for Accent {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl Accent {
    /// Puts the color into a page of the app, so the default never flashes while loading.
    pub(crate) fn page(self, html: Cow<'static, str>) -> Cow<'static, str> {
        match self.0 {
            None => html,
            Some(_) => html
                .replacen(
                    "<html ",
                    &format!("<html data-accent style=\"--pick:{self}\" "),
                    1,
                )
                .into(),
        }
    }
}

/// Id of a font that can be chosen.
pub(crate) fn known(id: &str) -> Option<&'static str> {
    FONTS.iter().find(|f| f.id == id).map(|f| f.id)
}

#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
pub struct Appearance {
    pub app: &'static str,
    pub screens: &'static str,
    pub accent: Accent,
}

impl Appearance {
    /// Unknown ids (other version, backup) and read errors yield the default.
    pub(crate) fn of(db: &Db) -> Self {
        let read = |key, default| {
            let id = db::kv_get(db, key);
            id.and_then(|id| known(&id)).unwrap_or(default)
        };
        Self {
            app: read(KV_APP, APP),
            screens: read(KV_SCREENS, screens_default()),
            accent: db::kv_get(db, KV_ACCENT)
                .and_then(|c| c.parse().ok())
                .unwrap_or_default(),
        }
    }
}

/// Only in the page of the wall.
const WALL_CSS: &str = "<link rel=\"stylesheet\" href=\"/pages/dashboard/dashboard.css\">";

/// Puts the chosen font into a page; with the default the page stays as it is.
pub(crate) fn page_html(rel: &str, html: &str, id: &str) -> String {
    let wall = rel == "index.html";
    let Some(font) = FONTS.iter().find(|f| f.id == id) else {
        return html.into();
    };
    if !wall && id == APP {
        return html.into();
    }
    let files = if wall { font.screens } else { font.app };
    let head: String = files
        .iter()
        .map(|f| format!("<link rel=\"preload\" href=\"/fonts/{f}.woff2\" as=\"font\" type=\"font/woff2\" crossorigin>\n"))
        .collect();
    let preloads = |l: &&str| !l.starts_with("<link rel=\"preload\" href=\"/fonts/");
    let kept: Vec<_> = html.split('\n').filter(preloads).collect();
    // Before the stylesheet that names Rleud: once that one is there, the browser may lay out the
    // page without waiting for the next one, and then loads the files of Rleud.
    let sheet = format!("<link data-font rel=\"stylesheet\" href=\"/fonts/{id}.css\">\n{WALL_CSS}");
    kept.join("\n")
        .replace(&format!("/fonts/{APP}.css"), &format!("/fonts/{id}.css"))
        .replacen(WALL_CSS, &sheet, 1)
        .replacen("</head>", &(head + "</head>"), 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the pidash-font-rleud package: a free font, and the page does not request Rleud.
    #[test]
    fn without_rleud_the_default_is_google_sans() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(default_in(dir.path()), FREE);
        std::fs::write(dir.path().join("Rleud-Medium.woff2"), "").unwrap();
        assert_eq!(default_in(dir.path()), RLEUD);
        assert_eq!(known(FREE), Some(FREE));
        let wall = std::fs::read_to_string("web/index.html").unwrap();
        let wall = page_html("index.html", &wall, FREE);
        assert!(!wall.contains("Rleud-"));
        let sheet = "<link data-font rel=\"stylesheet\" href=\"/fonts/google-sans.css\">";
        assert!(wall.contains(&format!("{sheet}\n{WALL_CSS}\n")));
    }
}
