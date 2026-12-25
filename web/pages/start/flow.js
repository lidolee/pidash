/* flow.js – what all steps of the setup wizard share. The order and moving on are in start.js; it
   sets `flow.next` once the page is ready. */
import { api } from "../../settings/js/api.js";
import { $ } from "../../settings/js/dom.js";

export const START = "/api/v1/start";
/** The only place for addresses outside the wizard. */
export const LINKS = { home: "/home", prayer: "/settings/prayer" };
export const flow = { next(){} };
/** At the end of a row that leads somewhere. */
export const CHEVRON = '<svg class="start__chev" viewBox="0 0 24 24" aria-hidden="true"><path d="M8.59,16.58L13.17,12L8.59,7.41L10,6L16,12L10,18L8.59,16.58Z"/></svg>';

export const fail = e => { if (!e.aborted) $("err").textContent = e.message; };
/** A button that waits: no second click, errors are shown below. */
export const run = (button, job) => button.addEventListener("click", async () => {
  if (button.disabled) return;
  button.disabled = true; $("err").textContent = "";
  try { await job(); } catch(e){ fail(e); }
  finally { button.disabled = false; }
});
/** Changes only these fields of the settings (like settings-form.js). */
export const save = patch => api.patch("/api/settings?actor=manual", patch);
/** Optional step: "Next" appears once something is set up, "Later" until then. */
export function setDone(step, done){
  const end = $("step-" + step).querySelector(".start__end");
  end.querySelector(".btn").hidden = !done;
  end.querySelector(".login__link").hidden = done;
}
