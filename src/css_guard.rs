//! Guards against class name collisions between the settings pages' own CSS
//! (`web/settings/settings.css`) and the design system (`web/fonts/base.css`).
//!
//! Such a collision is purely visual, so nothing else in the test suite sees it. Example: a
//! page names its container `.sys-bar`, which the design system already defines as a 6px pill
//! (`height:6px; overflow:hidden`), and the content is cut off.
//!
//! The check is lexical and needs no browser. It reports every BEM or modifier class
//! `.P__x` / `.P--x` defined in the page CSS whose prefix `.P` is a standalone base class of
//! the design system, while the full name `P__x` does not exist there. That is the signature
//! of a page extending a namespace it does not own.
//!
//! Overriding a child of the design system is fine (for example `.sys-tile__label{font-size}`,
//! where `sys-tile__label` itself is a design system class). Deliberate exceptions are listed
//! in [`ALLOWLIST`].

#[cfg(test)]
mod tests {
    const CSS: &str = include_str!("../web/fonts/base.css");
    const PAGE_CSS: &str = include_str!("../web/settings/settings.css");

    /// Deliberately accepted page classes whose prefix happens to be a base class of the
    /// design system.
    // `.btn--icon`: the page's own button variant (square with a centered icon).
    const ALLOWLIST: &[&str] = &["btn--icon"];

    fn is_class_char(c: u8) -> bool {
        c.is_ascii_alphanumeric() || c == b'-' || c == b'_'
    }

    /// All class tokens (without the leading dot) in any text.
    fn class_tokens(s: &str) -> Vec<&str> {
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'.' {
                let start = i + 1;
                let mut j = start;
                while j < b.len() && is_class_char(b[j]) {
                    j += 1;
                }
                // A valid class name does not start with a digit.
                if j > start && !b[start].is_ascii_digit() {
                    out.push(&s[start..j]);
                }
                i = j;
            } else {
                i += 1;
            }
        }
        out
    }

    /// Does `.class` occur as a complete token anywhere in the CSS?
    fn ds_has_class(css: &str, class: &str) -> bool {
        class_tokens(css).contains(&class)
    }

    /// Is `.class` defined in the CSS as a standalone ("bare") selector? Heuristic: the token
    /// is followed by `{` or `,` and preceded by `{`, `}`, `,` or the start of the file
    /// (ignoring whitespace), so it is the selector of a rule and not a descendant.
    fn ds_bare_defined(css: &str, class: &str) -> bool {
        let b = css.as_bytes();
        let pat = format!(".{class}");
        let pb = pat.as_bytes();
        let mut from = 0;
        while let Some(pos) = css[from..].find(&pat) {
            let at = from + pos;
            let after = at + pb.len();
            from = after;
            // Complete token, with no further class character after it?
            if after < b.len() && is_class_char(b[after]) {
                continue;
            }
            // Next non-whitespace character.
            let mut k = after;
            while k < b.len() && b[k].is_ascii_whitespace() {
                k += 1;
            }
            let follows_ok = k < b.len() && (b[k] == b'{' || b[k] == b',');
            if !follows_ok {
                continue;
            }
            // Previous non-whitespace character: a selector boundary?
            let mut p = at;
            let prev_ok = loop {
                if p == 0 {
                    break true;
                }
                p -= 1;
                if b[p].is_ascii_whitespace() {
                    continue;
                }
                break b[p] == b'{' || b[p] == b'}' || b[p] == b',';
            };
            if prev_ok {
                return true;
            }
        }
        false
    }

    /// Namespace prefix of a BEM or modifier class `P__x`/`P--x`, cut at the first `__` or `--`.
    /// `None` without such a boundary.
    fn bem_prefix(class: &str) -> Option<&str> {
        let a = class.find("__");
        let b = class.find("--");
        let cut = match (a, b) {
            (Some(x), Some(y)) => x.min(y),
            (Some(x), None) => x,
            (None, Some(y)) => y,
            (None, None) => return None,
        };
        if cut == 0 {
            None
        } else {
            Some(&class[..cut])
        }
    }

    /// Returns the classes styled by the page that extend a namespace of the design system.
    fn collisions<'a>(css: &str, style: &'a str, allow: &[&str]) -> Vec<&'a str> {
        let mut bad: Vec<&str> = Vec::new();
        for y in class_tokens(style) {
            if allow.contains(&y) || bad.contains(&y) {
                continue;
            }
            if let Some(prefix) = bem_prefix(y) {
                if ds_bare_defined(css, prefix) && !ds_has_class(css, y) {
                    bad.push(y);
                }
            }
        }
        bad
    }

    #[test]
    fn detects_the_collision_signature() {
        // The design system owns `.sys-bar` and `.sys-bar__fill`. The page styles
        // `.sys-bar__head` (unknown there), overrides `.sys-bar__fill` (known there) and
        // styles `.sys-tile__x` (no such base class there).
        let css = ".sys-bar { height: 6px; overflow: hidden; }\n.sys-bar__fill { height: 100%; }\n";
        let style = ".sys-bar__head{display:flex}\n.sys-bar__fill{background:red}\n.sys-tile__x{color:blue}\n";
        assert!(ds_bare_defined(css, "sys-bar"));
        assert!(!ds_has_class(css, "sys-bar__head"));
        assert!(ds_has_class(css, "sys-bar__fill"));
        assert!(!ds_bare_defined(css, "sys-tile"));
        // Only `sys-bar__head` is a collision.
        assert_eq!(collisions(css, style, &[]), vec!["sys-bar__head"]);
        // An allowlist entry suppresses the finding.
        assert!(collisions(css, style, &["sys-bar__head"]).is_empty());
    }

    /// The settings pages carry no inline CSS (everything is in settings.css): a `<style>`
    /// block would bypass the collision check.
    #[test]
    fn settings_pages_have_no_style_block() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/web/settings");
        let mut found = 0;
        for entry in std::fs::read_dir(dir).expect("read web/settings") {
            let path = entry.expect("directory entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("html") {
                continue;
            }
            found += 1;
            let html = std::fs::read_to_string(&path).expect("read HTML");
            assert!(
                !html.to_ascii_lowercase().contains("<style"),
                "{} contains a <style> block; CSS belongs in settings.css",
                path.display()
            );
        }
        assert!(found > 0, "no pages found in web/settings");
    }

    /// Every settings page loads its JavaScript as a native ES module from an existing file
    /// in `web/settings/js/pages/`.
    #[test]
    fn settings_pages_load_their_js_as_an_es_module() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/web");
        let mut found = 0;
        for entry in std::fs::read_dir(format!("{root}/settings")).expect("read web/settings") {
            let path = entry.expect("directory entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("html") {
                continue;
            }
            found += 1;
            let html = std::fs::read_to_string(&path).expect("read HTML");
            let src = html
                .split("<script type=\"module\" src=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or_else(|| panic!("{} loads no module script", path.display()));
            assert!(
                src.starts_with("/settings/js/pages/"),
                "{}: entry point {src} is not in /settings/js/pages/",
                path.display()
            );
            assert!(
                std::path::Path::new(&format!("{root}{src}")).is_file(),
                "{}: entry module {src} does not exist",
                path.display()
            );
            assert!(
                !html.contains("settings.js"),
                "{} refers to the removed settings.js",
                path.display()
            );
        }
        assert!(found > 0, "no pages found in web/settings");
    }

    #[test]
    fn settings_css_does_not_extend_design_system_namespaces() {
        assert!(!PAGE_CSS.is_empty(), "web/settings/settings.css is empty");

        let bad = collisions(CSS, PAGE_CSS, ALLOWLIST);

        assert!(
            bad.is_empty(),
            "CSS namespace collision: settings.css styles {bad:?} under a base class of the \
             design system (base.css) that does not know this child. Use the existing \
             component or rename the page's class (for example with a `pd-` prefix); a \
             deliberate exception belongs in ALLOWLIST."
        );
    }
}
