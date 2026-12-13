# Architecture

```
   disk (read-only)          public sites
        │                         │
  selah-media               selah-metadata
  names, tags, streams      TMDB, TVmaze, MusicBrainz, Open Library, feeds
        └───────────┬─────────────┘
               selah-server ──── SurrealDB (embedded, in --data)
               HTTP: /api  /media  /images  and the web interface
                    │
   ┌────────────────┼──────────────────┐
 browser         desktop app        Android app
 selah-web       selah-web in Tauri, with selah-audio playing the music
```

| | |
|---|---|
| `crates/protocol` | Types both sides share, and the decision between the original file and a converted one. No I/O. |
| `crates/media` | Turns a directory into items. Pure Rust: [symphonia](https://github.com/pdeljanov/Symphonia) for containers, [lofty](https://github.com/Serial-ATA/lofty-rs) for tags. |
| `crates/metadata` | Looks works up. Prefers no match to a wrong one. |
| `crates/server` | axum. `store.rs` has all the SurrealQL; `scanner.rs` keeps the database in step with the disk. |
| `crates/web` | Leptos, rendered in the client and built with Trunk. No npm. |
| `app/audio` | The audio engine: see [audio.md](audio.md). |
| `app/tauri` | The desktop and Android apps: the web interface, plus the engine. |

`app/` is a workspace of its own so that the server's `Cargo.lock`, which ruix
pins crate by crate, has none of the GUI's dependencies.

## Decisions

**The disk is the truth.** Items are derived from files, and an item's
identifier from its library and path, so the database can be deleted and
rebuilt; only users, subscriptions and progress are lost. Progress outlives an
item, in case it comes back. A library that is missing or empty is taken for a
disk that is not mounted, and nothing is removed.
Likewise, files in a folder that cannot be read are kept as they were, and so
are those on a disk mounted somewhere inside the library: a scan remembers which
directories are on a filesystem of their own, and one that is empty or gone
later is away. An administrator can forget it in the settings. Where the parts
of a library are on one filesystem, an emptied folder is an emptied folder.

**The configuration deletes nothing.** A library gets its identifier from its
first name and keeps it when its name or its directory changes (not both at
once). One that is left out is hidden, with its items and subscriptions, and is
back when it is configured again. An administrator can forget it for good.

**What the file says and what a site says are stored apart** (`Row::local` and
`Row::remote`) and merged when read. A scan replaces one and leaves the other.

**The client chooses how to play.** Only it knows what it can decode, so it
gets a description of the file and picks, in this order: the original; the
original video in an MP4 with AAC audio; a conversion to H.264. The last two
need `--ffmpeg`. A converted stream has no length and cannot be sought in, so
the client asks for a new one that starts at the right place.

**SurrealDB is embedded**, because ruix has no database services yet and one
process is easier to run than two. It uses SurrealKV, which is pure Rust. Note
its licence: the Business Source License, which allows this use but is not an
open-source licence. `store.rs` is the only module that knows about it.

**The engine says what has finished.** It plays on while the interface sleeps,
and takes a moment to obey, so the interface does not conclude from a change of
track that the one before was heard to its end: `PlayerState` says so.

**Two tokens.** A session has a token for everything and one that only reads
media and images. The apps put the second in addresses (`?t=`), because
`<video>` and `<img>` cannot send headers and addresses end up in logs. A
browser uses neither: it has an `HttpOnly`, `SameSite=Strict` cookie. The
database holds hashes of both tokens.

**Clients talk only to the server**, also for artwork and podcasts, so what
the household watches is not spread over a dozen sites. The exception is the
covers shown while searching for a podcast to subscribe to.
