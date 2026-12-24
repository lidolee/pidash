/* state.js – the shared, mutable state of all pages. ES modules cannot reassign imported bindings;
   with one shared object every module always sees the latest value. Data only: no logic, no
   imports. */

export const state = {
  /** Ambient state from the server: { source, shuffle, loop }. */
  amb: { source: "local", shuffle: true },
  /** Playlists loaded last (name lookup, card rendering). */
  playlists: [],
  /** Now-playing state rendered last (poll or SSE event). */
  np: { paused: false, title: "–" },
  /** Radio stations (loaded once, then cached); null = not loaded yet. */
  radioStations: null,
  /** Radio card expanded (part of the same accordion as the playlists). */
  radioOpen: false,
  /** Live TV sources (GET /api/v1/livetv); null = not loaded yet. */
  liveTv: null,
  /** Live TV card expanded (independent, open by default). */
  liveTvOpen: true,
  /** Picture of the current music and what the player shows right now (set again only on change). */
  npImg: "", npThumb: null,
  /** Number of favorites (built-in list "Favorites"). */
  favCount: 0,
  /** Displayed level of the speakers (volume.js); null = not known yet. */
  vol: null,
};

/** Source "Favorites" (built-in list from all playlists). */
export const FAV_ID = "favorites";

/** IDs of playlists with an expanded song list (accordion: at most one). */
export const openTracks = new Set();

/** Time slider: position advancing locally (pos at time `at`). */
export const seekState = { pos: 0, dur: 0, at: 0, paused: true, dragging: false };
