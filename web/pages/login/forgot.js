/* forgot.js – login page, "Forgot your password?": asks for a code, which appears on the device's own
   screen, and sets a new password with it. Rules: src/login/forgot.rs. */
import { T } from "../../settings/js/i18n.js";
import { api } from "../../settings/js/api.js";

const $ = id => document.getElementById(id);
const LOGIN = "/api/v1/login";

function open(on){
  $("reset").hidden = !on;
  $("login").hidden = $("screen").hidden = $("forgot").hidden = on;
  $("err").textContent = "";
  $("forgot-help").hidden = true;
}

/** One request at a time for `button`; an error is shown below the form, without a screen on the
    device together with the way to the guide. */
async function once(button, job){
  if (button.disabled) return;
  button.disabled = true;
  $("err").textContent = "";
  $("forgot-help").hidden = true;
  try { await job(); }
  catch(e){
    $("err").textContent = e.message;
    $("forgot-help").hidden = e.code !== "forgot_no_screen";
  }
  finally { button.disabled = false; }
}

/** Makes the device show a code: a new one, or the current one while it is valid. */
const ask = button => once(button, async () => {
  await api.post(LOGIN + "/forgot", {});
  open(true);
  $("reset-code").value = "";
  $("reset-code").focus();
});

/** Runs on the first click on "Forgot your password?" and asks for a code right away. `leave()` continues
    to the page someone wanted to open. */
export function initForgot(leave){
  const form = $("reset"), send = form.querySelector("[type=submit]");
  let done = false;
  for (const id of ["forgot", "reset-again"]) $(id).addEventListener("click", () => ask($(id)));
  $("reset-back").addEventListener("click", () => { open(false); $("password").focus(); });
  form.addEventListener("submit", e => {
    e.preventDefault();
    if (done) return leave();
    return once(send, async () => {
      await api.post(LOGIN + "/reset", { code: $("reset-code").value, password: $("reset-password").value });
      done = true;
      // Whoever forgot the password may not remember the name either.
      const name = await api.get(LOGIN).then(s => s.username, () => null);
      if (!name) return leave();
      $("reset-lead").textContent = T.login.resetDone({ name });
      $("reset-user").value = name;
      $("reset-fields").hidden = $("reset-again").hidden = $("reset-back").hidden = true;
      send.textContent = T.start.next;
    });
  });
  ask($("forgot"));
}
