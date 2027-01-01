//! Which modules may use which. Every rule here prevents a cycle between modules.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// `text` with everything that is not code (strings, characters, comments) blanked, char by char.
fn code_only(text: &str) -> Vec<char> {
    let c: Vec<char> = text.chars().collect();
    let mut out = c.clone();
    let ident = |x: char| x.is_alphanumeric() || x == '_';
    let mut i = 0;
    while i < c.len() {
        let at = |n: usize| c.get(n).copied().unwrap_or('\0');
        let from = i;
        let mut keep = false;
        if c[i] == '/' && at(i + 1) == '/' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if c[i] == '/' && at(i + 1) == '*' {
            i += 2;
            while i < c.len() && !(c[i] == '*' && at(i + 1) == '/') {
                i += 1;
            }
            i += 2;
        } else if c[i] == 'r'
            && (i == 0 || !ident(c[i - 1]))
            && (at(i + 1) == '"' || (at(i + 1) == '#' && matches!(at(i + 2), '"' | '#')))
        {
            let hashes = c[i + 1..].iter().take_while(|x| **x == '#').count();
            i += 2 + hashes;
            let ends =
                |at: usize| c[at] == '"' && c[at + 1..].iter().take(hashes).all(|x| *x == '#');
            while i < c.len() && !(ends(i) && c.len() - i > hashes) {
                i += 1;
            }
            i += 1 + hashes;
        } else if c[i] == '"' {
            i += 1;
            while i < c.len() && c[i] != '"' {
                i += if c[i] == '\\' { 2 } else { 1 };
            }
            i += 1;
        } else if c[i] == '\'' && at(i + 1) == '\\' {
            i += 3;
            while i < c.len() && c[i] != '\'' {
                i += 1;
            }
            i += 1;
        } else if c[i] == '\'' && at(i + 2) == '\'' {
            i += 3;
        } else {
            keep = true;
            i += 1;
        }
        if !keep {
            for x in &mut out[from..i.min(c.len())] {
                if *x != '\n' {
                    *x = ' ';
                }
            }
        }
    }
    out
}

/// `text` without what only exists in tests: every item behind `#[cfg(test)]`, whether it is a
/// declaration (`mod tests;`), a block or a single import. The rest of the file stays, and so do
/// the line numbers.
fn strip_tests(text: &str) -> String {
    const MARK: &str = "#[cfg(test)]";
    let code = code_only(text);
    let mut out: Vec<char> = text.chars().collect();
    let mark: Vec<char> = MARK.chars().collect();
    let mut i = 0;
    while i + mark.len() <= code.len() {
        if code[i..i + mark.len()] != mark[..] {
            i += 1;
            continue;
        }
        let from = i;
        i += mark.len();
        // Further attributes of the same item.
        loop {
            while i < code.len() && code[i].is_whitespace() {
                i += 1;
            }
            if code.get(i) != Some(&'#') {
                break;
            }
            while i < code.len() && code[i] != ']' {
                i += 1;
            }
            i += 1;
        }
        let (mut braces, mut others) = (0i32, 0i32);
        while i < code.len() {
            match code[i] {
                '{' => braces += 1,
                '(' | '[' => others += 1,
                ')' | ']' => others -= 1,
                '}' => braces -= 1,
                _ => {}
            }
            i += 1;
            let closed = code[i - 1] == '}' && braces == 0;
            let ended = code[i - 1] == ';' && braces == 0 && others == 0;
            if closed || ended {
                break;
            }
        }
        for x in &mut out[from..i.min(code.len())] {
            if *x != '\n' {
                *x = ' ';
            }
        }
    }
    out.into_iter().collect()
}

/// Is this a file of tests? By its own name or that of a folder, not by a word inside a name.
fn is_test_file(name: &str) -> bool {
    let whole = [
        "tests",
        "test_support",
        "testdata",
        "behaviour_snapshots",
        "css_guard",
    ];
    name.trim_end_matches(".rs")
        .split('/')
        .any(|part| whole.contains(&part) || part.ends_with("_tests"))
}

#[test]
fn only_tests_are_left_out_of_the_scan() {
    // A declaration at the top hides nothing below it.
    let top = "#[cfg(test)]\nmod tests;\nfn f() { std::env::var(\"X\"); }\n";
    assert!(strip_tests(top).contains("env::var"));
    assert!(!strip_tests(top).contains("mod tests"));
    // A block goes as a whole, what follows stays.
    let block = "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let s = \"}\"; x::y(); }\n}\nfn b() { z::w(); }\n";
    let left = strip_tests(block);
    assert!(
        left.contains("fn a") && left.contains("z::w") && !left.contains("x::y"),
        "{left}"
    );
    assert_eq!(left.lines().count(), block.lines().count());
    // Single items: an import, a function with brackets, further attributes.
    let items = "#[cfg(test)]\npub(crate) use a::{b, c};\n#[cfg(test)]\n#[allow(dead_code)]\nfn t(x: [u8; 2]) -> u8 { x[0] }\nfn keep() {}\n";
    let left = strip_tests(items);
    assert!(
        !left.contains("a::{b") && !left.contains("fn t") && left.contains("fn keep"),
        "{left}"
    );
    // The mark inside a string or a comment is none.
    let quoted = "let s = \"#[cfg(test)]\";\n// #[cfg(test)]\nfn keep() {}\n";
    assert!(strip_tests(quoted).contains("fn keep"));
    // Characters and raw strings with braces and quotes do not end a block early or late.
    let odd = "#[cfg(test)]\nmod t {\n    const A: char = '}';\n    const B: &str = r#\"}\"}\"#;\n    fn x<'a>(s: &'a str) {}\n}\nfn keep() {}\n";
    let left = strip_tests(odd);
    assert!(
        left.contains("fn keep") && !left.contains("const A") && !left.contains("fn x"),
        "{left}"
    );
    for (name, test) in [
        ("latest.rs", false),
        ("contest/x.rs", false),
        ("attest.rs", false),
        ("downloader/tests.rs", true),
        ("lights/service_tests.rs", true),
        ("plugins/displays/api/tests/a.rs", true),
        ("test_support.rs", true),
        ("livetv/testdata.rs", true),
    ] {
        assert_eq!(is_test_file(name), test, "{name}");
    }
}

/// Lines without comments and without test code, as `file:line: text`. An import over several
/// lines counts as one, at the number of its first line.
fn lines(matches: impl Fn(&str) -> bool) -> Vec<String> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let mut out = Vec::new();
    for p in files {
        let name = p.strip_prefix(&src).unwrap().to_str().unwrap();
        if is_test_file(name) || !matches(name) {
            continue;
        }
        for (at, l) in joined(&std::fs::read_to_string(&p).unwrap()) {
            out.push(format!("{name}:{at}: {l}"));
        }
    }
    assert!(!out.is_empty(), "no sources found");
    out
}

/// Does the line call the module, including through `use crate::{…}`?
fn uses(line: &str, module: &str) -> bool {
    let word = |t: &str| {
        t.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|w| w == module)
    };
    line.contains(&format!("crate::{module}::"))
        || line.contains(&format!("crate::{module};"))
        || line.split_once("crate::{").is_some_and(|(_, l)| word(l))
}

#[test]
fn only_the_router_calls_the_api() {
    let outside = lines(|n| !n.starts_with("api") && n != "router.rs");
    let bad: Vec<_> = outside.iter().filter(|l| uses(l, "api")).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Everything builds on `db`, so `db` itself builds on almost nothing.
#[test]
fn the_database_knows_no_domain_modules() {
    let allowed = ["crate::db::", "crate::env_config::", "crate::files"];
    let db = lines(|n| n.starts_with("db"));
    let bad: Vec<_> = db
        .iter()
        .filter(|l| l.contains("crate::") && !allowed.iter().any(|a| l.contains(a)))
        .collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The lamp service client serves every hub; which ones there are is up to the plugins.
#[test]
fn the_lamp_client_names_no_hub() {
    let client = lines(|n| n.starts_with("lights"));
    let names = ["ikea", "hue\""];
    let bad: Vec<_> = client
        .iter()
        .filter(|l| names.iter().any(|n| l.to_lowercase().contains(n)))
        .collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Code of a file without comments, tests and empty lines, every `use …;` joined into one line;
/// each with the number of its first line.
fn joined(text: &str) -> Vec<(usize, String)> {
    let code = strip_tests(text);
    let mut out = Vec::new();
    let mut import: Option<(usize, String)> = None;
    for (i, l) in code.lines().map(str::trim).enumerate() {
        if l.is_empty() || l.starts_with("//") {
            continue;
        }
        let (at, mut line) = import.take().unwrap_or((i + 1, String::new()));
        line += l;
        let is_import = line.starts_with("use ") || line.contains(") use ");
        if is_import && !line.contains(';') {
            line.push(' ');
            import = Some((at, line));
        } else {
            out.push((at, line));
        }
    }
    out
}

#[test]
fn an_import_over_several_lines_is_seen() {
    let text = "// a\nuse crate::{\n    api::{x, y},\n    db,\n};\n\nfn f() {}\n";
    let found = joined(text);
    let at: Vec<usize> = found.iter().map(|(at, _)| *at).collect();
    assert_eq!(at, [2, 7]);
    let names = |module: &str| found.iter().any(|(_, l)| uses(l, module));
    assert!(names("api") && names("db") && !names("audio"));
}

/// Does the line reach into the plugin module `id`? Imports by any path, code by `id::`.
fn names_plugin(line: &str, id: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let is_import = line.starts_with("use ") || line.contains(") use ");
    if is_import {
        let through = ["super::", "plugins::"].iter().any(|p| line.contains(p));
        return through && line.split(|c| !ident(c)).any(|w| w == id);
    }
    ["super", "plugins"]
        .iter()
        .any(|p| line.contains(&format!("{p}::{id}::")))
}

/// What the line names directly below `plugins`, the module that holds all plugins: `*` for a
/// glob, `self` and `as` for the module itself under any name. `supers`: how many `super::` lead
/// from the file to `plugins`.
fn below_plugins(line: &str, supers: usize) -> Vec<String> {
    const AS: char = '\u{1}';
    let s: String = line.replace(" as ", &AS.to_string());
    let s: Vec<char> = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let up: Vec<char> = vec!["super"; supers].join("::").chars().collect();
    let plugins: Vec<char> = "plugins".chars().collect();
    let segment = |from: usize| -> String {
        let from = from + s[from..].iter().take_while(|c| **c == ' ').count();
        let end = s[from..].iter().position(|c| !ident(*c) && *c != '*');
        s[from..end.map_or(s.len(), |e| from + e)].iter().collect()
    };
    let mut out = Vec::new();
    for at in 0..s.len() {
        let before = at.checked_sub(1).map(|b| s[b]);
        let after = |word: &[char]| {
            let fits = s[at..].starts_with(word) && !before.is_some_and(ident);
            fits.then(|| at + word.len())
        };
        // `super` counts from the left: one more in front or behind leads somewhere else.
        let by_super = after(&up).filter(|end| {
            before != Some(':') && !s[*end..].starts_with(&"::super".chars().collect::<Vec<_>>())
        });
        let Some(end) = after(&plugins).or(by_super) else {
            continue;
        };
        if s.get(end) == Some(&AS) {
            out.push("as".into());
        }
        if !s[end..].starts_with(&[':', ':']) {
            continue;
        }
        if s.get(end + 2) != Some(&'{') {
            out.push(segment(end + 2));
            continue;
        }
        // A group: the first segment of every entry at its top level.
        let (mut depth, mut start) = (0, end + 3);
        for (i, c) in s.iter().enumerate().skip(end + 2) {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            if (*c == ',' && depth == 1) || depth == 0 {
                out.push(segment(start));
                start = i + 1;
            }
            if depth == 0 {
                break;
            }
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

/// Does the line reach another plugin or open a way to one that this scan could not follow?
fn leaves_its_plugin(line: &str, supers: usize, own: &str, ids: &[&str]) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let named = below_plugins(line, supers);
    let open = |w: &String| ["*", "self", "as"].contains(&w.as_str());
    // Without a way in, a bare `other::` can only be a module of its own; with one it is the plugin.
    let bare = |id: &&str| {
        let path = format!("{id}::");
        line.match_indices(&path).any(|(at, _)| {
            let before = line[..at].chars().next_back();
            !before.is_some_and(|c| ident(c) || c == ':' || c == '.')
        })
    };
    let others = || ids.iter().filter(|id| **id != own);
    named.iter().any(open)
        || others().any(|id| named.iter().any(|w| w == id) || names_plugin(line, id))
        || (line.starts_with("use ") && others().any(bare))
}

#[test]
fn no_detour_to_another_plugin_goes_unnoticed() {
    let ids = ["desk", "sunrise", "weather"];
    let leaves = |text: &str, supers| {
        joined(text)
            .iter()
            .any(|(_, l)| leaves_its_plugin(l, supers, "desk", &ids))
    };
    for (text, supers) in [
        // Everything of `plugins` at once, then the other plugin without any prefix.
        ("use super::*;\nfn f() { weather::Weather::default(); }", 1),
        ("use super::super::*;", 2),
        ("use crate::plugins::*;", 1),
        ("use crate::{db, plugins::*};", 3),
        // `plugins` under another name.
        ("use super as up;\nfn f() { up::weather::x(); }", 1),
        ("use crate::plugins as p;", 2),
        ("use crate::plugins::{self, Plugin};", 1),
        ("use crate::plugins::{self as p};", 1),
        ("use super::super::{self as p};", 2),
        // The other plugin itself, by every path.
        ("use super::weather;", 1),
        ("use super::{Plugin, weather::Weather};", 1),
        ("use super::super::sunrise::open;", 2),
        ("fn f() { super::super::sunrise::open(); }", 2),
        ("fn f() { crate::plugins::weather::x(); }", 3),
        ("use weather::Weather;", 1),
    ] {
        assert!(leaves(text, supers), "{text}");
    }
    for (text, supers) in [
        // Its own modules and the contract.
        ("use super::*;", 2),
        ("use super::{api, control::Ctl};", 2),
        ("use super::{Plugin, Task};", 1),
        ("use super::super::{Plugin, Task};", 2),
        ("use crate::plugins::{Forget, Plugin};", 2),
        ("use super::desk_helper as helper;", 2),
        ("let x = state.plugins.off();", 1),
        ("fn f(weather: u8) -> u8 { weather }", 1),
        ("use crate::weather_units::Unit;", 1),
    ] {
        assert!(!leaves(text, supers), "{text}");
    }
}

#[test]
fn every_way_to_name_a_plugin_is_recognized() {
    for text in [
        "use super::{sunrise, Plugin, Task};",
        "use crate::plugins::{\n    sunrise,\n    weather,\n};",
        "use crate::plugins::sunrise;",
        "use crate::{db, plugins::{sunrise}};",
        "fn f() { crate::plugins::sunrise::open(); }",
    ] {
        assert!(
            joined(text).iter().any(|(_, l)| names_plugin(l, "sunrise")),
            "{text}"
        );
    }
    for text in [
        "// super::sunrise",
        "use super::{Plugin, Task};",
        "let sunrise = 1;",
    ] {
        assert!(
            !joined(text).iter().any(|(_, l)| names_plugin(l, "sunrise")),
            "{text}"
        );
    }
}

/// The plugin modules are private to `plugins.rs`, so the compiler keeps the core out. Among
/// themselves only this test does.
#[test]
fn no_plugin_names_another() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let contract = std::fs::read_to_string(src.join("plugins.rs")).unwrap();
    let ids: Vec<_> = contract
        .lines()
        .filter_map(|l| l.strip_prefix("mod ")?.strip_suffix(';'))
        .collect();
    assert!(ids.len() >= 2, "{ids:?}");
    assert!(!contract.contains("pub(crate) mod ") && !contract.contains("pub mod "));
    let mut files = Vec::new();
    sources(&src.join("plugins"), &mut files);
    for p in &files {
        let name = p
            .strip_prefix(src.join("plugins"))
            .unwrap()
            .to_str()
            .unwrap();
        let own = name.split(['/', '.']).next().unwrap();
        assert!(ids.contains(&own), "{name} belongs to no plugin");
        if is_test_file(name) {
            continue;
        }
        // `desk.rs` is one `super` below `plugins`, `desk/api.rs` two.
        let supers = name.matches('/').count() + 1;
        for (_, line) in joined(&std::fs::read_to_string(p).unwrap()) {
            let leaves = leaves_its_plugin(&line, supers, own, &ids);
            assert!(!leaves, "{name}: {line}");
        }
    }
}

/// Is something of the type of axum's own `Json` taken here, by whatever path and also wrapped as
/// in `Option<Json<T>>`? Returning one is fine.
fn takes_axum_json(line: &str) -> bool {
    line.match_indices("Json<").any(|(at, _)| {
        let mut before = &line[..at];
        while let Some(rest) = ["axum::", "extract::", "Option<", "Result<"]
            .iter()
            .find_map(|part| before.strip_suffix(part))
        {
            before = rest;
        }
        before.ends_with(": ")
    })
}

#[test]
fn every_way_to_take_json_is_recognized() {
    for text in [
        "Json(b): Json<Body>,",
        "async fn f(body: Json<Body>) -> Answer {",
        "body: axum::Json<Body>,",
        "body: axum::extract::Json<Body>,",
        "body: Option<Json<Body>>,",
        "body: Result<axum::Json<Body>, JsonRejection>,",
    ] {
        assert!(takes_axum_json(text), "{text}");
    }
    for text in [
        "JsonBody(b): JsonBody<Body>,",
        "body: Option<JsonBody<Body>>,",
        "async fn f(id: u32) -> Json<Value> {",
        ") -> Result<Json<Value>, AppError> {",
        "Json::<T>::from_request(req, state)",
    ] {
        assert!(!takes_axum_json(text), "{text}");
    }
}

/// axum's own `Json` answers a broken body in plain text instead of the error envelope.
#[test]
fn handlers_take_json_through_the_common_extractor() {
    let taken = lines(|n| n != "extract.rs");
    let bad: Vec<_> = taken.iter().filter(|l| takes_axum_json(l)).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn only_env_config_reads_environment_variables() {
    let rest = lines(|n| n != "env_config.rs");
    let bad: Vec<_> = rest.iter().filter(|l| l.contains("env::var")).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The picture of a song comes from the plugin that fetched it (`TrackFetcher::picture`): no file
/// of the core builds an address of that host, not even inside a string.
#[test]
fn the_core_builds_no_picture_address_of_youtube() {
    let core = lines(|n| !n.starts_with("plugins"));
    let bad: Vec<_> = core.iter().filter(|l| l.contains("ytimg")).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Scripts of the pages that may name a host of YouTube, and why. Every other one shows only what
/// the device itself holds.
const SCRIPTS_NAMING_YOUTUBE: [(&str, &str); 7] = [
    ("livetv.js", "Live TV on the wall: the poster of a video"),
    (
        "pages/dashboard/youtube.js",
        "the YouTube plugin on the wall: YouTube's own player, loaded only while a video is open",
    ),
    (
        "settings/js/livetv.js",
        "Live TV: the example address in its form",
    ),
    (
        "settings/js/search.js",
        "the search of the YouTube plugin: its hits",
    ),
    ("settings/js/sources.js", "Live TV: the poster of a video"),
    (
        "settings/js/titles.js",
        "picture, page and title of a song, only while the YouTube plugin is on",
    ),
    (
        "settings/js/youtube.js",
        "the tab \"YouTube\": it reads the video out of a pasted address",
    ),
];

#[test]
fn only_these_scripts_name_a_host_of_youtube() {
    fn scripts(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                scripts(&p, out);
            } else if p.extension().is_some_and(|x| x == "js") {
                out.push(p);
            }
        }
    }
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let mut files = Vec::new();
    scripts(&web, &mut files);
    assert!(files.len() > 100, "only {} scripts found", files.len());
    let mut found = Vec::new();
    for p in files {
        let name = p.strip_prefix(&web).unwrap().to_str().unwrap().to_string();
        // The texts name YouTube to people; they are no addresses.
        let texts = name.contains("/i18n/");
        let text = std::fs::read_to_string(&p).unwrap();
        let hosts = ["ytimg.com", "youtube.com", "youtu.be", "noembed.com"];
        if !texts && hosts.iter().any(|h| text.contains(h)) {
            found.push(name);
        }
    }
    found.sort();
    let allowed: Vec<_> = SCRIPTS_NAMING_YOUTUBE
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(found, allowed);
    let gated = std::fs::read_to_string(web.join("settings/js/titles.js")).unwrap();
    assert!(gated.contains("const YT = !isOff(\"youtube\");"));
}
