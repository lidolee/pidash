# Media library

PiDash downloads songs from YouTube once and plays them from disk. This page describes storage, the download queue and the
text file for moving playlists. It applies when `yt-dlp` is available, for example through the package
`pidash-youtube`, which brings `pidash-ytdlp`.

Respect the copyright and the terms of the service you download from.

## Storage

```
/var/lib/pidash/media            PIDASH_MEDIA
├── library/<video-id>.mp3       one file per video, shared by all playlists
├── .incoming/<video-id>/        work folder of a running download, emptied at start
└── ambient/<playlist>/          storage of old versions; its files are linked into library/ at start
```

`src/library.rs` stores a finished file atomically: sync the file, rename it, sync the folder. A file is deleted when no playlist
refers to the video any more. PiDash never deletes files merely because they are missing in the database: with an empty or damaged
database that would erase the whole library.

At start, songs whose file is missing go back into the queue. Nothing is deleted.

## Download queue

The queue is the database itself: every song without a file and without a final error is waiting. It therefore survives a
restart. A single worker (`src/plugins/youtube/worker.rs`) loads one video after the other in playing order:

1. Songs whose video is already in the library are done first, without asking YouTube.
2. Check that at least 2 GB are free.
3. `yt-dlp` downloads the audio track only.
4. `ffmpeg` converts it to MP3 (`-q:a 5`).
5. Store it in the library.

Reading a YouTube playlist adds at most its first 100 videos. The database key `ambient_max_tracks` changes that number.
The limit counts for new songs: reading the playlist again keeps what is already there, so a playlist can grow beyond it.
Reading it again removes the songs that came from it and are no longer in it. Songs added by hand stay, and so do those from
before PiDash recorded where a song came from (`tracks.from_source`).

### Errors

| Situation | Reaction |
|---|---|
| Download fails | Up to three attempts, after 30 seconds and 2 minutes. Then the song shows the reason and can be retried |
| Too little space | Waits and checks again every 5 minutes. Does not count as an attempt |
| No internet | Waits 2 minutes. Does not count as an attempt |
| YouTube asks for a sign-in ("not a bot") | Downloads, playlists and search pause for 6 hours |

To avoid that last case, PiDash leaves at least 10 seconds between downloads and limits its requests to 40 per hour and
purpose (`src/tools/ytgate.rs`).

### Progress

`GET /api/v1/downloads` returns the current state. Open pages receive the event `download` from
[`GET /api/v1/audio/events`](api.md#live-events), at most every 250 ms per video. Phases are `queued`, `downloading`, `converting`, `done` and
`failed`.

`percent` is `null` if YouTube does not report a size; the interface then shows activity without a number.

## Playlists as a text file

**Settings → Update and backup** exports all playlists as a text file and imports it again. The format is easy to write by hand: a name,
then one YouTube link per line.

```
Jazz
https://www.youtube.com/playlist?list=…
https://www.youtube.com/watch?v=…

Morning
https://www.youtube.com/watch?v=…
```

- An import only adds. Songs are appended to a playlist of the same name; otherwise a new one is created.
- Limits: 4 MiB, 50 playlists, 1000 links per playlist. A file beyond them, or without a single valid link, is rejected as a whole.
- Titles, favorites and shuffle are not included. Use a [backup](configuration.md#data-and-backup) for those.
