# selah on ruix

selah is written to run on [ruix](https://github.com/callam-graham/ruix) and
follows [Building apps for ruix](https://callam-graham.github.io/ruix/building-apps.html).
Nothing ties it to ruix: the same binary runs under systemd or by hand.

**It runs as a native container**, not as a WebAssembly component. It keeps a
database open, scans in the background, uses threads, and starts ffmpeg, and
none of that fits WASI 0.2. Metadata lookups are the part most likely to
become a component later.

| The contract | selah |
|---|---|
| Configuration | Arguments, or `SELAH_*` environment variables. No configuration file. `selah-server --help` |
| State | `--data`, the only directory it writes to |
| Media | Each `--library KIND=DIR`; read only |
| Secrets | `--admin-password-file` (first start only) and `--tmdb-key-file` |
| Network, in | `--listen unix:/run/selah/http.sock`, plain HTTP/1.1 behind `ruix-proxy`; uses `X-Forwarded-Proto` |
| Network, out | HTTPS to the hosts below. None with `--offline` |
| Signals | Ends within three seconds of SIGTERM, even while streaming |
| Logs | Standard error, one line for each event. `SELAH_LOG=debug` for more |
| Cryptography | rustls with aws-lc-rs, which prefers X25519MLKEM768. Passwords: Argon2id |
| Build | `cargo build --release --locked -p selah-server`; no network, no Node. The web interface is a separate archive of static files for `--web`, attached to each release |

Hosts it contacts: `api.themoviedb.org`, `image.tmdb.org`, `api.tvmaze.com`,
`static.tvmaze.com`, `musicbrainz.org`, `coverartarchive.org`, `archive.org`
and its subdomains, `openlibrary.org`, `covers.openlibrary.org`.
A native container gets the machine's network for this with `(host-network)`.

It needs CA certificates to start, even with `--offline`: `SSL_CERT_FILE`
names them where `/etc/ssl` is empty, as in a ruix container.

## The package and the service

They are in the ruix channel, as `scheme/lib/selah.scm` and
`scheme/lib/services/selah.scm`, and pin a release: the server is built there
from the tag's source, and the web interface is the release's
`selah-web-VERSION.tar.gz`. A machine says:

```scheme
(service selah-service-type
         (selah-configuration
          (list (selah-library "movies" "/srv/media/Movies")
                (selah-library "shows" "/srv/media/Shows")
                (selah-library "music" "/srv/media/Music"))
          (selah-tmdb-key)))
(service reverse-proxy-service-type
         (reverse-proxy-configuration
          (list (proxy-route "media.example.org" (unix-backend "/run/selah" "http.sock")))))
```

with its package, `selah`, in the system's `definitions`, and the secrets
`selah/admin` and `selah/tmdb` sent by `ruix deploy --secrets`.
`scheme/systems/media.scm` there is a whole machine. It has not been deployed yet.

For a new version, change the version and both hashes in `selah.scm` and
`services/selah.scm`, and generate the list of crates again with
`ruix import crates`. `ruix lint --cve --cargo-lock Cargo.lock` has three
findings, in crates that only a WebAssembly build of SurrealDB would use.

## What selah needs from ruix

ruix's roadmap keeps a list, "What the apps need". From selah:

- ffmpeg as a package, for converting what browsers cannot play. Without it
  selah works, and plays only what the client can decode.
- Access to a GPU from a container, for converting 4K video in real time.
- The `wasm32-unknown-unknown` target, wasm-bindgen and Trunk, to build the web
  interface on ruix rather than ship it as prebuilt files.
