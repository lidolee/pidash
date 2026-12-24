// Fills in the texts from _locales/ (browser language, otherwise English) in the popup and the
// options page. `data-t` sets the text, `data-t-<attribute>` an attribute.
"use strict";

const t = (key, ...values) => chrome.i18n.getMessage(key, values);

document.documentElement.lang = t("lang");
for (const el of document.querySelectorAll("[data-t]")) el.textContent = t(el.dataset.t);
for (const attr of ["placeholder", "aria-label"]) {
  for (const el of document.querySelectorAll(`[data-t-${attr}]`)) el.setAttribute(attr, t(el.getAttribute(`data-t-${attr}`)));
}
