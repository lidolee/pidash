//! Texts in the chosen language. They all live in `web/settings/js/i18n/{en,de}.js`;
//! docs/i18n.md explains how to add more.
//!
//! The server itself writes English (the Stream Deck and other clients read that). Next to
//! every sentence that exists as a template under `server`, it puts a code and values ([`find`],
//! [`annotate`]), from which the UI builds the sentence in its language. In the pages
//! themselves, [`fill`] inserts the texts for `{{key}}`.

use std::sync::OnceLock;

use axum::http::{header, HeaderMap};
use axum::Json;
use serde::Serialize;
use serde_json::{json, Map, Value};

pub const LANGUAGES: [&str; 2] = ["en", "de"];

/// Language chosen in this browser before signing in (web/settings/js/lang.js).
fn remembered(headers: &HeaderMap) -> Option<&str> {
    let all = headers.get_all(header::COOKIE).iter();
    all.filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix("pidash_lang="))
}

/// The chosen language, else the one remembered in the browser, else the browser's, else English.
pub fn language(chosen: &str, headers: &HeaderMap) -> &'static str {
    let known = |l: &str| LANGUAGES.into_iter().find(|k| *k == l);
    let wanted = headers.get(header::ACCEPT_LANGUAGE);
    let wanted = wanted.and_then(|v| v.to_str().ok()).unwrap_or_default();
    let mut best = ("en", 0.0);
    for entry in wanted.split(',') {
        let (tag, rest) = entry.split_once(';').unwrap_or((entry, ""));
        let q = rest.trim().strip_prefix("q=").map_or(Ok(1.0), str::parse);
        let main = tag.trim().split('-').next().unwrap_or_default();
        if let (Some(l), Ok(q)) = (known(&main.to_ascii_lowercase()), q) {
            if q > best.1 {
                best = (l, q);
            }
        }
    }
    known(chosen)
        .or_else(|| known(remembered(headers)?))
        .unwrap_or(best.0)
}

/// Content of a catalog file: the JSON between the first and the last brace.
pub fn parse(file: &str) -> Value {
    let json = file
        .find('{')
        .zip(file.rfind('}'))
        .and_then(|(a, b)| file.get(a..=b));
    serde_json::from_str(json.unwrap_or_default()).unwrap_or_default()
}

/// Inserts `{{key}}` and `{{key n=5}}`; `{{lang}}` is the language itself. The texts may contain
/// markup; `"` and `&` are safe in attributes too.
pub fn fill(page: &str, lang: &str, texts: &Value) -> String {
    let mut out = String::with_capacity(page.len() + page.len() / 4);
    let mut rest = page;
    while let Some((before, after)) = rest.split_once("{{") {
        let Some((what, tail)) = after.split_once("}}") else {
            break;
        };
        out.push_str(before);
        let mut words = what.split(' ');
        let key = words.next().unwrap_or_default();
        if key == "lang" {
            out.push_str(lang);
        } else {
            let text = texts.pointer(&format!("/{}", key.replace('.', "/")));
            let mut text = text.and_then(Value::as_str).unwrap_or(key).to_string();
            for (name, value) in words.filter_map(|w| w.split_once('=')) {
                text = text.replace(&format!("{{{name}}}"), value);
            }
            out.push_str(&text.replace('&', "&amp;").replace('"', "&quot;"));
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// An English template, split at its placeholders.
struct Template {
    code: String,
    /// Fixed text before, between and after the values.
    fixed: Vec<String>,
    names: Vec<String>,
}

fn templates() -> &'static [Template] {
    static ALL: OnceLock<Vec<Template>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = Vec::new();
        let en = parse(include_str!("../web/settings/js/i18n/en.js"));
        collect(&en["server"], "", &mut all);
        // Most specific template first.
        all.sort_by_key(|t| std::cmp::Reverse(t.weight()));
        all
    })
}

fn collect(group: &Value, prefix: &str, all: &mut Vec<Template>) {
    for (key, value) in group.as_object().into_iter().flatten() {
        let code = format!("{prefix}{key}");
        let Some(text) = value.as_str() else {
            collect(value, &format!("{code}."), all);
            continue;
        };
        let mut parts = text.split('{');
        let mut fixed = vec![parts.next().unwrap_or_default().to_string()];
        let mut names = Vec::new();
        for (name, after) in parts.filter_map(|p| p.split_once('}')) {
            names.push(name.to_string());
            fixed.push(after.to_string());
        }
        all.push(Template { code, fixed, names });
    }
}

impl Template {
    fn weight(&self) -> usize {
        self.fixed.iter().map(String::len).sum()
    }

    /// The values, if `text` was built from this template.
    fn values(&self, text: &str) -> Option<Map<String, Value>> {
        let (first, others) = self.fixed.split_first()?;
        let mut rest = text.strip_prefix(first.as_str())?;
        if self.names.is_empty() {
            return rest.is_empty().then(Map::new);
        }
        let mut values = Map::new();
        for (i, (name, after)) in self.names.iter().zip(others).enumerate() {
            let last = i + 1 == self.names.len();
            let end = if last {
                rest.strip_suffix(after.as_str())?.len()
            } else {
                rest.find(after.as_str())?
            };
            let raw = rest.get(..end).filter(|v| !v.is_empty())?;
            rest = rest.get(end + after.len()..)?;
            // These values are themselves sentences or names from the catalog.
            let nested = matches!(name.as_str(), "why" | "what" | "prayer" | "field");
            let known = nested.then(|| find(raw)).flatten();
            values.insert(name.clone(), known.unwrap_or_else(|| json!(raw)));
        }
        // Hardly anything but placeholders ("{id}: {why}"): only counts if a value is known.
        let vague = self.weight() < 4 && !values.values().any(Value::is_object);
        (!vague).then_some(values)
    }
}

/// Code and values for an English sentence of the server.
pub fn find(text: &str) -> Option<Value> {
    templates().iter().find_map(|t| {
        let values = t.values(text)?;
        Some(json!({ "code": t.code, "values": values }))
    })
}

/// Puts the code and values next to every text under one of the `keys` (`<key>_i18n`), at any
/// depth in lists and objects.
pub fn annotate(value: &mut Value, keys: &[&str]) {
    match value {
        Value::Array(list) => list.iter_mut().for_each(|v| annotate(v, keys)),
        Value::Object(map) => {
            map.values_mut().for_each(|v| annotate(v, keys));
            for key in keys {
                if let Some(found) = map.get(*key).and_then(Value::as_str).and_then(find) {
                    map.insert(format!("{key}_i18n"), found);
                }
            }
        }
        _ => {}
    }
}

/// Response with codes, see [`annotate`].
pub fn json(body: impl Serialize, keys: &[&str]) -> Json<Value> {
    let mut value = serde_json::to_value(body).unwrap_or_default();
    annotate(&mut value, keys);
    Json(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{build_request, send, TestApp};
    use axum::http::Method;

    #[test]
    fn language_from_setting_then_browser_then_english() {
        let browser = |v: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::ACCEPT_LANGUAGE, v.parse().unwrap());
            h
        };
        for (chosen, wants, lang) in [
            ("", "de-CH,de;q=0.9,en;q=0.8", "de"),
            ("", "en-GB,en;q=0.9,de;q=0.8", "en"),
            ("", "fr-CH,fr;q=0.9,de;q=0.7,en;q=0.5", "de"),
            ("", "tr", "en"),
            ("", "", "en"),
            ("en", "de", "en"),
            ("de", "en", "de"),
            ("xx", "de", "de"),
        ] {
            assert_eq!(language(chosen, &browser(wants)), lang, "{chosen} {wants}");
        }
        // Chosen before signing in: beats the browser, but not the setting.
        for (chosen, cookie, lang) in [
            ("", "a=1; pidash_lang=en", "en"),
            ("de", "pidash_lang=en", "de"),
            ("", "pidash_lang=xx", "de"),
        ] {
            let mut h = browser("de");
            h.insert(header::COOKIE, cookie.parse().unwrap());
            assert_eq!(language(chosen, &h), lang, "{chosen} {cookie}");
        }
    }

    #[test]
    fn pages_are_filled_with_values_and_safe_in_attributes() {
        let texts = json!({"a": {"b": "Only \"{n}\" & <b>more</b>"}});
        assert_eq!(
            fill("<p lang={{lang}}>{{a.b n=5}}</p>", "de", &texts),
            "<p lang=de>Only &quot;5&quot; &amp; <b>more</b></p>"
        );
        assert_eq!(fill("{{missing}} {{", "de", &texts), "missing {{");
    }

    #[test]
    fn sentences_get_code_and_values() {
        assert_eq!(
            find("Could not save settings: Invalid value for latitude: 95 (allowed -90..=90)"),
            Some(json!({"code": "settings_save", "values": {"why": {
                "code": "value_invalid",
                "values": {"field": {"code": "field.latitude", "values": {}},
                           "value": "95", "lo": "-90", "hi": "90"}}}}))
        );
        assert_eq!(find("Nasheed: soft"), None, "names are not a message");
        let mut v = json!([{"text": "The storage is full. PiDash can no longer save anything reliably.", "hint": null}]);
        annotate(&mut v, &["text", "hint"]);
        assert_eq!(v[0]["text_i18n"]["code"], "disk_full");
        assert!(v[0].get("hint_i18n").is_none());
    }

    /// Errors caused by wrong API calls: the UI never triggers them.
    const API_MISUSE: &[&str] = &[
        "Invalid value for 7: 7",
        "Not a Sunrise TV position",
        "More Bluetooth speakers need PIDASH_OUTPUT=direct",
        "Not a Bluetooth address",
        "Not a room name",
        "Not an address",
        "Unknown calculation",
        "Too many Bluetooth speakers",
        "action is missing",
        "action: play|pause|next|prev|stop|loop|seek",
        "actor not allowed here (only routine|external)",
        "hours: 0, 1, 2 or 4",
        "invalid device ID",
        "invalid display id",
        "invalid group name",
        "latency_ms must be 0..=7 (buffer 1000 ms)",
        "minutes (1–720), end_of_track or off required",
        "ms must be between -7 and 7",
        "seek: position (seconds, 0–86400) required",
        "unknown action",
        "unknown category",
        "unknown cmd",
        "unknown font",
        "unknown color",
    ];

    /// Parts that appear inside other sentences or only go to the log.
    const PARTS: &[&str] = &[
        "7 (allowed 7..=7)",
        "7: 7",
        // Combined with each cause, the sentence has a template (output_soon and so on).
        "7 The call to prayer for 7 will not be heard.",
        " code 0x7",
        "/proc not readable",
        "Backup failed",
        "file is empty or truncated",
        "Not a channel list",
        "invalid TOML: 7",
        // `of` is empty or " of <date>"; both forms have a template.
        "The database was damaged or missing. PiDash restored the backup7; playlist changes made after that are gone.",
    ];

    /// Their texts go to the log, the terminal or into another message as a value; or tests.
    const INNER: [&str; 9] = [
        "process.rs",
        "error.rs",
        "codec.rs",
        "ctx.rs",
        "cli.rs",
        "ids.rs",
        "tests.rs",
        "i18n.rs",
        "snapshots.rs",
    ];

    /// Every English sentence that can reach the UI as an error has a template.
    #[test]
    fn every_message_has_a_template() {
        let mut missing = Vec::new();
        for (file, text) in messages() {
            let internal = [
                "backup directory ",
                "database backup ",
                "create database directory ",
                "repair ",
                "SQLite ",
                "backup: ",
                "damaged: ",
            ];
            let known = API_MISUSE.contains(&text.as_str()) || PARTS.contains(&text.as_str());
            if !known && !internal.iter().any(|g| text.starts_with(g)) && find(&text).is_none() {
                missing.push(format!("{file}: {text}"));
            }
        }
        assert!(
            missing.is_empty(),
            "without a template under `server`:\n{}",
            missing.join("\n")
        );
    }

    /// Strings in calls that build a message for people.
    fn messages() -> Vec<(String, String)> {
        const CALLS: [&str; 13] = [
            "BadRequest(",
            "NotFound(",
            "Conflict(",
            "Unavailable(",
            "ServerError(",
            "error_response(",
            "coded_response(",
            "forbidden(",
            "bad(",
            "Notice::new(",
            "Some(Problem {",
            "#[error(",
            "const LOCKED: &str =",
        ];
        let mut found = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from("src")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let name = path.display().to_string();
                let code = std::fs::read_to_string(&path).unwrap_or_default();
                let code = code
                    .split("#[cfg(test)]\nmod tests")
                    .next()
                    .unwrap_or_default();
                if INNER.iter().any(|f| name.ends_with(f)) {
                    continue;
                }
                for call in CALLS {
                    for (at, _) in code.match_indices(call) {
                        let args = &code[at + call.len()..];
                        // Up to the end of the statement or function.
                        let ends = [args.find(";\n"), args.find("\n}")];
                        let end = ends.into_iter().flatten().min().unwrap_or(args.len());
                        for text in literals(&args[..end.min(700)]) {
                            found.push((name.clone(), text));
                        }
                    }
                }
            }
        }
        // Notices and the messages of the update scripts: every full sentence in them.
        for name in ["src/problems.rs", "packaging/libexec/pidash-update.sh"] {
            let code = std::fs::read_to_string(name).unwrap();
            let code = code.split("#[cfg(test)]").next().unwrap_or_default();
            let lines: String = code
                .lines()
                .filter(|l| !l.trim_start().starts_with(['#', '/']))
                .map(|l| format!("{l}\n"))
                .collect();
            let sentence = |t: &String| t.contains(' ') && t.ends_with(['.', '?']);
            let texts = literals(&lines).into_iter().filter(sentence);
            found.extend(texts.map(|t| (name.to_string(), t)));
        }
        found
    }

    /// Sentences in `code`; placeholders of `format!` become a value.
    fn literals(code: &str) -> Vec<String> {
        let (mut out, mut rest) = (Vec::new(), code);
        while let Some((_, after)) = rest.split_once('"') {
            let mut text = String::new();
            let mut chars = after.char_indices();
            let mut end = after.len();
            while let Some((i, c)) = chars.next() {
                match c {
                    '"' => {
                        end = i + 1;
                        break;
                    }
                    '\\' => match chars.next() {
                        Some((_, '\n')) => {
                            let skip = after[i + 2..].len() - after[i + 2..].trim_start().len();
                            for _ in 0..skip {
                                chars.next();
                            }
                        }
                        Some((_, c)) => text.push(c),
                        None => {}
                    },
                    '{' => {
                        for (_, c) in chars.by_ref() {
                            if c == '}' {
                                break;
                            }
                        }
                        text.push('7');
                    }
                    c => text.push(c),
                }
            }
            rest = after.get(end..).unwrap_or_default();
            if text.contains(' ') {
                out.push(text);
            }
        }
        out
    }

    #[tokio::test]
    async fn pages_come_in_the_chosen_language() {
        let app = TestApp::new();
        let get = |path: &str| {
            let mut r = build_request(Method::GET, path, None);
            let german = "de-CH,de;q=0.9".parse().unwrap();
            r.headers_mut().insert(header::ACCEPT_LANGUAGE, german);
            let router = app.router.clone();
            async move { send(&router, r).await.body.to_string() }
        };
        assert!(get("/listen").await.contains("<html lang=\\\"de\\\">"));
        assert!(get("/login").await.contains("<html lang=\\\"de\\\">"));
        assert!(
            get("/").await.contains("<html lang=\\\"en\\\""),
            "displays: English"
        );
        app.state.settings.write().screen_language = "de".into();
        app.state.settings.write().language = "en".into();
        assert!(get("/").await.contains("<html lang=\\\"de\\\""));
        assert!(get("/listen").await.contains("<html lang=\\\"en\\\">"));
        assert!(get("/manifest.webmanifest").await.contains("Gebetszeiten"));
        for page in ["/", "/listen", "/login", "/start", "/manifest.webmanifest"] {
            assert!(!get(page).await.contains("{{"), "{page}");
        }
    }
}
