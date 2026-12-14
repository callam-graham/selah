# selah

A private media server for a homelab: films, TV, music, home videos and
audiobooks. The server, the web interface and the audio engine are written
in Rust.

**It is young.** It works, it has tests, and it has not been lived with yet.
[The roadmap](docs/roadmap.md) says what is missing. Keep it inside your network
or behind a VPN.

- **A folder of files is the library.** `Films/Nosferatu (1922).mkv` is enough:
  see [the layout](docs/library-layout.md), which is Jellyfin's in most respects.
  selah only ever reads it.
- **Details and artwork** from TMDB, TVmaze, MusicBrainz, the Cover Art Archive
  and Open Library, or none at all with `--offline`.
- **Music as it was recorded.** The apps decode it themselves and set the device
  to the file's own rate and depth, without gaps, and [say so](docs/audio.md)
  when anything touches the samples.
- **The original file first.** Video is converted only for a player that cannot
  decode it, and only if you give the server ffmpeg.
- **One binary and one directory.** The database is inside.
- **Everything works from the keyboard.**

It is part of [ruix](https://github.com/callam-graham/ruix), where it runs as a
container, but runs on any Linux: see [docs/ruix.md](docs/ruix.md).

## Try it

[A release](https://github.com/callam-graham/selah/releases) has the server as
one static program for x86_64 Linux, and the web interface to unpack and give to
`--web`. To build them instead, with Rust 1.98 or newer, and
[Trunk](https://trunkrs.dev) for the web interface:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk
(cd crates/web && trunk build --release)
cargo build --release -p selah-server

echo "a good password" > admin.password
target/release/selah-server --data data --web crates/web/dist \
    --admin-password-file admin.password \
    --library movies=/media/Films --library shows=/media/TV \
    --library music=/media/Music --ffmpeg ffmpeg
```

Open <http://127.0.0.1:8420> and sign in as `admin`. `--help` lists the rest,
and everything can be set with `SELAH_*` variables too. To be reached from
other machines it needs `--listen 0.0.0.0:8420`, or better, a proxy that adds
HTTPS.

**Films need a key from TMDB**, which is free:
[ask for one](https://www.themoviedb.org/settings/api) and pass its file as
`--tmdb-key-file`. Shows, music and books do without.

## The apps

The same interface with a native audio engine, for the desktop and Android.

```sh
cargo install --locked tauri-cli
cd app/tauri
cargo tauri build                                       # Linux packages
cargo tauri android build --debug --apk --target aarch64
```

On Linux the build needs the development files of WebKitGTK 4.1 and ALSA.
Playing video also needs GStreamer's "good" and "libav" plugins
(`gst-plugins-good` and `gst-libav` on Arch); without them WebKitGTK stops when
a film is opened. Music does not need them.

The Android build needs the SDK and NDK, with `ANDROID_HOME` and `NDK_HOME`
set. **The Android app has been built but not yet run on a phone.**

## More

[Architecture](docs/architecture.md) ·
[Library layout](docs/library-layout.md) ·
[Audio](docs/audio.md) ·
[Running on ruix](docs/ruix.md) ·
[Roadmap](docs/roadmap.md)

The code is under the [MIT licence](LICENSE). The database it embeds, SurrealDB,
is under the Business Source License, which allows running selah but is not an
open-source licence.

This product uses the TMDB API but is not endorsed or certified by TMDB. Data on
TV shows comes from [TVmaze](https://www.tvmaze.com) (CC BY-SA).
