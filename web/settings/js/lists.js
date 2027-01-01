/* lists.js – mediator between the player and the areas (Home, playlists, radio, Live TV). After
   every command the player triggers redraws of the lists, and the lists control the player.
   Instead of importing each other, the player (and tracks.js) calls these hooks; every loaded
   area registers its own. */

const hooks = [];
const call = name => arg => { for (const h of hooks) if (h[name]) h[name](arg); };

export const lists = {
  /** New state of title, source or pause: redraw the markers from the cache. */
  paint: call("paint"),
  /** A different title than before. */
  track: call("track"),
  /** Lists have changed (command, push from the server): reload. */
  reload: call("reload"),
  /** Progress of a download (SSE). */
  download: call("download"),
  /** New state of Sunrise TV (sunrise-state.js). */
  sunrise: call("sunrise"),
  /** A video from YouTube opened or closed on the screens. */
  youtube: call("youtube"),
  /** A device was added or removed (devices-state.js). */
  devices: call("devices"),
};

/** Register hooks (once per area, before the first load). */
export function connectLists(h){ hooks.push(h); }
