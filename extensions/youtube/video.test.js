// Tests for video.js: `deno test extensions/youtube/`.
import "./video.js";

const { isYouTube, videoId, cleanTitle } = globalThis.PidashVideo;
const same = (got, want, msg = "") => { if (got !== want) throw new Error(`${msg} ${JSON.stringify(got)} instead of ${JSON.stringify(want)}`); };

Deno.test("video: the id from every kind of address", () => {
  for (const [url, want] of [
    ["https://www.youtube.com/watch?v=abcdefghijk", "abcdefghijk"],
    ["https://www.youtube.com/watch?v=abc-_fghijk&list=PL123&index=4&t=10s", "abc-_fghijk"],
    ["https://music.youtube.com/watch?v=abcdefghijk&list=RDAMVM", "abcdefghijk"],
    ["https://m.youtube.com/watch?v=abcdefghijk", "abcdefghijk"],
    ["https://youtu.be/abcdefghijk?si=x", "abcdefghijk"],
    ["https://www.youtube.com/shorts/abcdefghijk", "abcdefghijk"],
    ["https://www.youtube.com/live/abcdefghijk", "abcdefghijk"],
    ["https://www.youtube.com/embed/abcdefghijk", "abcdefghijk"],
    ["https://www.youtube.com/playlist?list=PL123", ""],
    ["https://www.youtube.com/watch?v=tooshort", ""],
    ["https://www.youtube.com/watch?v=abcdefghijk%22", ""],
    ["https://www.youtube.com/", ""],
    ["https://music.youtube.com/", ""],
    // Another site with the same kind of address is not a video for PiDash.
    ["https://example.com/watch?v=abcdefghijk", ""],
    ["https://notyoutube.com/watch?v=abcdefghijk", ""],
    ["", ""],
    ["chrome://extensions", ""],
  ]) same(videoId(url), want, url);
});

Deno.test("video: what counts as YouTube", () => {
  for (const url of ["https://www.youtube.com/", "https://music.youtube.com/x", "https://youtu.be/abc", "https://YouTube.com/"]) same(isYouTube(url), true, url);
  for (const url of ["https://youtube.com.evil.example/", "https://evilyoutube.com/", "about:blank", "", undefined]) same(isYouTube(url), false, String(url));
});

Deno.test("video: the title without what YouTube adds", () => {
  for (const [title, want] of [
    ["Song - YouTube", "Song"],
    ["Song - YouTube Music", "Song"],
    ["(3) Song - YouTube", "Song"],
    ["(99+) Artist - Song (Live) - YouTube", "Artist - Song (Live)"],
    ["  Song – YouTube  ", "Song"],
    ["Song | YouTube Music", "Song"],
    ["YouTube", ""],
    ["YouTube Music", ""],
    ["(1) YouTube", ""],
    ["Why I left YouTube", "Why I left YouTube"],
    ["(2019) Concert - YouTube", "(2019) Concert"],
    ["Song (2019) - YouTube", "Song (2019)"],
    ["", ""],
    [undefined, ""],
    [null, ""],
  ]) same(cleanTitle(title), want, String(title));
  same(cleanTitle("x".repeat(500) + " - YouTube").length, 200);
});
