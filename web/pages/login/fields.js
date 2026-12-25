/* fields.js – login page, the fields: shows a password on request and says in plain words what is
   wrong with a new account before it is sent. The server decides (src/login/account.rs). */
import { T } from "../../settings/js/i18n.js";

const PASSWORD_MIN = 10;

/** Every checkbox with `data-shows` = id of its password field. */
export function initShowPassword(){
  for (const box of document.querySelectorAll("[data-shows]")){
    const field = document.getElementById(box.dataset.shows);
    const show = () => { field.type = box.checked ? "text" : "password"; };
    box.addEventListener("change", show);
    show();   // after a reload some browsers restore the tick
  }
}

/** Shows what is wrong below each field and goes to the first one; `true` if nothing is. */
export function newAccountOk(username, password){
  const wrong = [
    [username, /\s/.test(username.value.trim()) && T.login.noSpaces],
    [password, [...password.value].length < PASSWORD_MIN && T.login.passwordShort(PASSWORD_MIN)],
  ].filter(([field, text]) => {
    document.getElementById(field.id + "-err").textContent = text || "";
    field.setAttribute("aria-invalid", String(!!text));
    return text;
  });
  if (wrong.length) wrong[0][0].focus();
  return !wrong.length;
}
