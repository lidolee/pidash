/* plugins.js – plugins that are switched off (src/plugins.rs names them in `<html data-off>`). */
const off = (document.documentElement.dataset.off || "").split(" ");
export const isOff = id => off.includes(id);
/** The devices someone adds by hand, as far as their plugin is on (add-device.js lists them,
 *  src/setup.rs knows the same four, settings.css hides the way to "Devices" when all four are
 *  off and nothing is set up). A desk and a speaker report by themselves. */
export const ADDABLE = ["ikea", "hue", "displays", "sunrise"].filter(id => !isOff(id));
/** The steps of the setup that exist with these switches, in their order (src/start.rs leaves the
 *  same ones out): the sound check belongs to the prayer times, the calendar to its plugin. */
export const STEPS = ["place", "sound", "calendar", "screens", "devices"]
  .filter(id => id === "sound" ? !isOff("prayer") : id === "devices" ? ADDABLE.length > 0 : !isOff(id));
/** Does the plugin work with these switches (GET /api/v1/plugins)? */
export const works = p => p.on && !p.needs && !p.missing;
