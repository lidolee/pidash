# Design guide

The look of the app (`/home`, `/listen`, `/devices`, `/settings`), the setup and the sign-in page. The binding source is
`web/settings/settings.css`; its tokens are at the top of the file. It builds on `web/fonts/base.css`. The wall display has its own
stylesheet, `web/pages/dashboard/dashboard.css`.

## Principles

- White background and **anthracite** as the only accent, reversed in the dark theme. Green means "running" and nothing else.
- Corners have a radius of 4 px.
- Titles, navigation, player and tiles are in the HTML from the start, so nothing jumps while loading.
  `tests/web/settings-html.test.ts` keeps them in line with the modules.
- A list never pushes what is below it. Until it is there, the rest of the page stays hidden, for 1 s; after that the
  list keeps the height it had on the last visit, and on a first visit the rest waits for it for up to 5 s
  (`revealAfter` in `web/settings/js/nav.js`).
- Capital letters only for field names and tags, set in CSS; the text itself stays normal. No weight above 700.
- No monospaced font, except for the digits of the setup code on a screen. Numbers are aligned with `font-variant-numeric: tabular-nums`.

## Tokens

| Token | Value |
|---|---|
| `--accent-fill`, `--accent-fg` | Filled areas and the text on them |
| `--accent-ink` | Text in the accent color |
| `--focus` | Focus ring |
| `--radius`, `--radius-pill` | 4 px, fully round |
| `--ctrl-h` | Height of buttons and fields: 32 px; 36 px in the setup and at sign-in; 44 px on touch screens |
| `--chip-h` | Height of chips: 20 px |
| `--fs-xs` … `--fs-2xl` | 12, 14, 16, 18, 24, 30 px |
| `--sp-1` … `--sp-7` | 4, 8, 12, 16, 24, 32, 48 px |

Use the tokens for sizes and spacing. Exceptions are drawn dimensions such as icons and slider tracks. No `style="…"` in the markup except for
calculated values such as the width of a bar.

## Color

Buttons, switches and markings use only the `--accent-*` tokens. Under Settings → Appearance another color can replace the anthracite of the app;
`settings.css` adjusts its lightness so that it stays readable in both themes. The wall displays keep their own colors.

## Fonts

Under Settings → Appearance the app and the wall displays each have their own font. All are served by PiDash itself. Each has a
stylesheet `/fonts/<id>.css` that sets `--font-family`; Arabic glyphs are loaded only when needed. The page names the chosen font already in its
HTML (`src/appearance.rs`), and open pages switch on the event `appearance`.

`scripts/build-fonts.py` creates the files in `web/fonts/` and documents source and checksum of each font.

## Rules

- **Scrolling:** only the page scrolls. Lists, search and navigation have no scroll area of their own. Exceptions: wide tables
  scroll sideways, and a menu taller than the window scrolls inside.
- **Long lists** show ten rows and a button for the rest (`js/limit.js`). Always set the content with `setListHtml`: it keeps state, focus and
  open menus.
- **Rows on a phone** (up to 560 px): handle, picture, title, one button. Everything else moves into the menu; no action is lost.
- **Headings:** one title per page. A section title that only repeats it gets `.sr-only`.
- **Focus:** one `:focus-visible` rule with at least 3:1 contrast in both themes.
- **Touch:** rows, buttons and fields are at least 44 px high. Switches and handles have a larger invisible touch area.
- **Contrast:** text at least 4.5:1, icons at least 3:1, on every surface of both themes.
- **Loading errors** are neither "loading" nor "empty": `js/load-error.js` shows the reason and a retry button (`failedLoad` decides when). Data that is already there stays.
- **A choice shows at once** and is sent afterwards: `showThenSend` in `js/optimistic.js` takes back only what the failed command changed, and
  drops answers that are older than the choice.

## Components

| Component | Classes |
|---|---|
| Card with header | `.list`, `.list__head`, `.list__name`, `.list__badge`, `.list__actions` |
| Row | `.trk`, `.trk__thumb`, `.trk__title`, `.trk__meta`; devices `.dev-row` |
| Slider | `.st-slider`, `.dev-sl`; `.dev-sl--inline` for switches and choices |
| Group | `.dev-group` |
| Tile | `.kpi`, `.sys-tile` |
| Chip | `.badge`, `.list__badge`, `.who` |
| Button | `.btn`, `.btn--primary`, `.btn--sm`, `.btn--icon` |
| Field | `.gh-input`, `.gh-field-label` |
| Switch | `.ptog` |
| Hint | `.st-hint`, `.disp-hint` |
| Loading, empty or error box | `.st-note` |
| Empty state | `.pd-empty` |

Icons are filled [Material Design Icons](https://pictogrammers.com/library/mdi/) on a 24 px grid, drawn with `currentColor`
(`web/settings/js/icons.js`).

Texts: see [i18n.md](i18n.md).
