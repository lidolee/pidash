#!/usr/bin/env bash
# Builds the documentation pages from docs/, SECURITY.md and CONTRIBUTING.md with mdBook and
# checks every internal link. Also usable locally.
#
#   build-docs.sh OUT          look at it: python3 -m http.server -d OUT
#
# mdBook because it is one finished program without packages of its own, brings search, light
# and dark, and loads nothing from other servers.
set -euo pipefail
out="$(realpath -m "${1:?build-docs.sh OUT}")"
cd "$(dirname "$0")/../.."
repo=https://github.com/lidolee/pidash

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
ver=0.5.4
case "$(uname -m)" in
  x86_64) sum=5222beabd3e37dc5be0d18ff99b79058469354db5c220153a1b92db5ba12be89 ;;
  aarch64) sum=753e5c5c363ee8a56972344dcf91466f005a51db84a7aeffe427ae3ef83d6d44 ;;
  *) echo "build-docs: no mdBook for $(uname -m)" >&2; exit 1 ;;
esac
curl -fsSL --retry 5 --retry-all-errors -o "$tmp/mdbook.tgz" \
  "https://github.com/rust-lang/mdBook/releases/download/v$ver/mdbook-v$ver-$(uname -m)-unknown-linux-musl.tar.gz"
echo "$sum  $tmp/mdbook.tgz" | sha256sum -c --quiet -
tar xzf "$tmp/mdbook.tgz" -C "$tmp" mdbook

# The pages keep the links that work on GitHub; here they are moved to the place in the book.
mkdir -p "$tmp/book/src" "$tmp/book/theme"
cp -R docs/. "$tmp/book/src/"
rm -r "$tmp/book/src/site"
cp SECURITY.md CONTRIBUTING.md "$tmp/book/src/"
cp docs/site/SUMMARY.md "$tmp/book/src/"
cp docs/site/book.toml docs/site/style.css "$tmp/book/"
cp web/icons/favicon.svg "$tmp/book/theme/favicon.svg"
cp web/icons/favicon-32.png "$tmp/book/theme/favicon.png"
sed -i -E 's#\]\(docs/#](#g' "$tmp"/book/src/{SECURITY,CONTRIBUTING}.md
sed -i -E "s#\]\(\.\./(SECURITY|CONTRIBUTING)\.md#](\1.md#g; s#\]\(\.\./([^)]*)\)#]($repo/tree/master/\1)#g" "$tmp"/book/src/*.md
sed -i -E "s#\]\(\.\./\.\./(SECURITY|CONTRIBUTING)\.md#](../\1.md#g; s#\]\(\.\./\.\./([^)]*)\)#]($repo/tree/master/\1)#g" "$tmp"/book/src/architecture/*.md

# Every document has its place in the navigation.
while read -r page; do
  grep -qF "($page)" docs/site/SUMMARY.md || { echo "build-docs: docs/$page is missing in docs/site/SUMMARY.md" >&2; exit 1; }
done < <(cd docs && find . -name '*.md' ! -path './site/*' -printf '%P\n')

rm -rf "$out"
"$tmp/mdbook" build "$tmp/book" -d "$out"

python3 -I - "$out" <<'PY'
import html.parser, pathlib, sys, urllib.parse

root = pathlib.Path(sys.argv[1])


class Page(html.parser.HTMLParser):
    def __init__(self, file):
        super().__init__()
        self.ids, self.links, self.loads = set(), [], []
        self.feed(file.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        self.ids.update(v for k in ("id", "name") if (v := a.get(k)))
        if tag == "a" and a.get("href"):
            self.links.append(a["href"])
        if tag in ("script", "img", "iframe") and a.get("src"):
            self.loads.append(a["src"])
        if tag == "link" and a.get("href"):
            self.loads.append(a["href"])


pages = {f: Page(f) for f in root.rglob("*.html")}
errors = []
for file, page in pages.items():
    if file.name in ("print.html", "404.html", "toc.html"):
        continue
    for url in page.loads:
        if urllib.parse.urlsplit(url).netloc:
            errors.append(f"{file.relative_to(root)}: loads {url}")
    for url in page.links:
        u = urllib.parse.urlsplit(url)
        if u.scheme or u.netloc:
            continue
        target = (file.parent / urllib.parse.unquote(u.path)).resolve() if u.path else file
        if not target.exists():
            errors.append(f"{file.relative_to(root)}: {url} does not exist")
        elif u.fragment and target in pages and urllib.parse.unquote(u.fragment) not in pages[target].ids:
            errors.append(f"{file.relative_to(root)}: {url}: no such heading")
print("\n".join(errors), file=sys.stderr)
sys.exit(bool(errors))
PY
echo "build-docs: $(find "$out" -name '*.html' | wc -l) pages in $out"
