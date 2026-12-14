# selah

A private media server for a homelab, in Rust: films, TV, music, home videos
and audiobooks, with a web interface and apps for the desktop and Android.
Read [docs/architecture.md](docs/architecture.md) first.

## selah is part of the ruix ecosystem

[ruix](https://github.com/callam-graham/ruix) is the declarative Linux
distribution selah is meant to run on, as a container behind ruix's proxy.
**Before designing or changing anything about how selah runs, read the ruix
documentation**, at its public address rather than in a local checkout:

- [Building apps for ruix](https://callam-graham.github.io/ruix/building-apps.html):
  the contract for processes, configuration, state, secrets, networking,
  logging, cryptography and builds, with a checklist for agents. selah follows it.
- [Service isolation](https://callam-graham.github.io/ruix/isolation.html):
  containers and WebAssembly services.
- [Guide for agents](https://callam-graham.github.io/ruix/agents.html), for
  writing the package recipe, which lives in a ruix channel and not here.
- [The manual](https://callam-graham.github.io/ruix/) and
  [the repository](https://github.com/callam-graham/ruix).

[docs/ruix.md](docs/ruix.md) says how selah maps onto the contract: a native
container, and why. Keep it true. Something selah needs that ruix lacks goes
in its last section, not into a workaround.

## Rules

- **Pure Rust where there is a choice.** A C dependency in the server needs a
  reason in the change that adds it. ffmpeg is an optional program, never a
  library. No Node or npm. Kotlin only where Android has no other way.
- **The server's workspace builds with Rust 1.98**, which is what ruix has, as a
  static musl binary. `Cargo.lock` is committed, and nothing may download in a build.
- **Tests use no network.** Metadata tests run against a local server. To try
  the real sites, use `cargo run -p selah-metadata --example lookup`.
- **Never write to a library**, and never take an empty or missing directory for
  a library whose files were deleted.
- **No match is better than a wrong match** when looking up metadata.
- **Audio is not altered in silence.** Whatever changes the samples is named in
  the signal path the player shows; see [docs/audio.md](docs/audio.md). `bit_perfect`
  has to be true when it says so.
- **All SurrealQL is in `crates/server/src/store.rs`.** If stored documents change
  shape, raise `SCHEMA` and write the migration.
- **The keyboard first** in the interface: everything works without a mouse, and
  `crates/web/src/keys.rs` lists the keys.
- The repository is public. No personal details, host names or media from a real
  library in code, tests, documents or commits. Commits use the noreply address
  set in this checkout's Git configuration.

## Layout

| | |
|---|---|
| `crates/` | The server's workspace: `protocol`, `media`, `metadata`, `server`, `web` |
| `app/` | A separate workspace: `audio` (the engine) and `tauri` (desktop and Android) |
| `docs/` | Also [the library layout](docs/library-layout.md) and [the roadmap](docs/roadmap.md) |
| `scripts/` | `dev-media.sh` makes a small library of every kind; `dev-server.sh` serves it; `release-files.sh` packs a release |

## Commands

```sh
cargo test                                    # the server's workspace
cargo clippy --all-targets -- -D warnings
cargo clippy -p selah-web --target wasm32-unknown-unknown -- -D warnings
cargo fmt --all
(cd crates/web && trunk build)                # into crates/web/dist
scripts/dev-media.sh && scripts/dev-server.sh # http://127.0.0.1:8420, admin / "dev password"
(cd app && cargo test && cargo clippy --all-targets -- -D warnings)
```

`.github/workflows/ci.yml` runs all of this, and builds the static server and
the Android app. For a tag `vVERSION` it also attaches the server and the web
interface to the release, where ruix's recipe fetches the latter: never replace
a file of a release.
