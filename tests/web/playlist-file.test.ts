// playlist-file.js: the file goes to the server unchanged and the result is shown in plain words.
import "./texts.ts"; // loads the English texts
import { Doc } from "./dom.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const doc = new Doc();
let sent: { url: string; body: unknown; type: string } | null = null;
let answer = () => new Response("{}");
setGlobals({
  document: doc,
  fetch: (url: string, init: { body: unknown; headers: Record<string, string> }) => {
    sent = { url, body: init.body, type: init.headers["Content-Type"] };
    return Promise.resolve(answer());
  },
});
const { init: initPlaylistFile } = await import("../../web/settings/js/playlist-file.js");

Deno.test("playlists: the import sends the file and reports new, existing and invalid links", async () => {
  doc.body.innerHTML = '<button id="plf-import"></button><input type="file" id="plf-file"><span id="plf-msg"></span>';
  initPlaylistFile();
  const input = doc.getElementById("plf-file")! as unknown as { files: Blob[]; fire(t: string): void };
  const msg = () => doc.getElementById("plf-msg")!.textContent;
  const pick = async (file: Blob) => {
    input.files = [file];
    input.fire("change");
    for (let i = 0; i < 6; i++) await flush();
  };
  const file = new Blob(["Jazz\nhttps://youtu.be/aaaaaaaaaaa\n"]);
  answer = () => Response.json({ playlists_created: 1, added: 1, existing: 3, invalid: 2 });
  await pick(file);
  eq(sent!.body === file, true, "unchanged");
  eq([sent!.url, sent!.type], ["/api/v1/library/import", "text/plain"]);
  eq(msg(), "1 link added (1 new playlist), 3 already there, 2 not valid.");

  answer = () => Response.json({ playlists_created: 0, added: 0, existing: 1, invalid: 0, skipped: 2 });
  await pick(file);
  eq(
    msg(),
    "0 links added, 1 already there, 0 not valid. 2 further YouTube playlists were left out because YouTube is off.",
  );

  answer = () => Response.json({ error: { message: "no YouTube links found in this file" } }, { status: 400 });
  await pick(file);
  eq(msg(), "Import failed: no YouTube links found in this file");
  eq(doc.getElementById("plf-import")!.disabled, false, "usable again");
});
