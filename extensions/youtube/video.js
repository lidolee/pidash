// What the extension reads from a YouTube tab: is it YouTube, which video, and its plain title.
// Shared by the popup and the background worker, so both agree on what "the same video" is.
"use strict";

function isYouTube(u) {
  try {
    const url = new URL(u);
    const h = url.hostname.toLowerCase();
    return h === "youtu.be" || h === "youtube.com" || h.endsWith(".youtube.com");
  } catch {
    return false;
  }
}

// Extract the 11-char YouTube video id from a tab URL. Handles
// youtube.com/watch?v=ID, youtu.be/ID, youtube.com/shorts/ID and
// music.youtube.com/watch?v=ID. Returns "" when no video id is present
// (e.g. a playlist page with no v= param) or the page is not YouTube.
function videoId(u) {
  if (!isYouTube(u)) return "";
  const url = new URL(u);
  const host = url.hostname.toLowerCase();
  const isValid = (id) => /^[A-Za-z0-9_-]{11}$/.test(id);

  // youtu.be/ID
  if (host === "youtu.be") {
    const id = url.pathname.split("/").filter(Boolean)[0] || "";
    return isValid(id) ? id : "";
  }

  // youtube.com / music.youtube.com / *.youtube.com
  const v = url.searchParams.get("v");
  if (v && isValid(v)) return v;

  // /shorts/ID, /embed/ID, /live/ID
  const parts = url.pathname.split("/").filter(Boolean);
  if (parts.length >= 2 && ["shorts", "embed", "live"].includes(parts[0])) {
    return isValid(parts[1]) ? parts[1] : "";
  }

  return "";
}

const TITLE_MAX = 200;

// The tab title without what YouTube adds around the video's name: the count of unread
// notifications in front ("(3) ", at most "(99+) "; a year like "(2019)" belongs to the name) and
// the site name behind. A tab that shows only the site name has no title yet.
function cleanTitle(title) {
  const s = String(title == null ? "" : title).trim()
    .replace(/^\(\d{1,2}\+?\)\s+/, "")
    .replace(/(?:^|\s+[-–—|]\s+)YouTube(?: Music)?$/, "")
    .trim();
  return s.length > TITLE_MAX ? s.slice(0, TITLE_MAX).trim() : s;
}

globalThis.PidashVideo = { isYouTube, videoId, cleanTitle };
