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
| Build | `cargo build --release --locked -p selah-server`; no network, no Node. The web interface is a separate archive of static files for `--web` |

Hosts it contacts: `api.themoviedb.org`, `image.tmdb.org`, `api.tvmaze.com`,
`static.tvmaze.com`, `musicbrainz.org`, `coverartarchive.org`, `archive.org`
and its subdomains, `openlibrary.org`, `covers.openlibrary.org`,
`itunes.apple.com`, and the hosts of subscribed podcasts. A native container
gets the machine's network for this with `(host-network)`.

## A service type

This belongs in the channel that deploys selah, with a package made by
`cargo-package` from a tagged release. It has not been deployed yet.

```scheme
(define (selah-configuration media) (list "selah" media))

(define selah-service-type
  (service-type
   "selah"
   (list
    (service-extension steelman-root-service-type
      (lambda (c)
        (list (steelman-service "selah"
                (list (file-append "selah-0.1.0" "/bin/selah-server")
                      "--listen" "unix:/run/selah/http.sock"
                      "--data" "/var/lib/selah"
                      "--web" (file-append "selah-web-0.1.0" "/share/selah-web")
                      "--admin-password-file" "/run/secrets/selah/admin"
                      "--tmdb-key-file" "/run/secrets/selah/tmdb"
                      "--library" (string-append "movies=" (cadr c) "/Movies")
                      "--library" (string-append "shows=" (cadr c) "/Shows")
                      "--library" (string-append "music=" (cadr c) "/Music"))
                (user "selah")
                (writable-paths "/run/selah" "/var/lib/selah")
                (secrets "/run/secrets/selah/admin" "/run/secrets/selah/tmdb")
                (container (readable-paths (cadr c))
                           (host-network)
                           (memory-limit-mib 2048)
                           (task-limit 256))))))
    (service-extension account-service-type
      (lambda (c) (list (user-group "selah" 991)
                        (user-account "selah" 991 "selah" "/var/empty"))))
    (service-extension activation-service-type
      (lambda (c) (list (create-directory "/run/selah" 493 (owner "selah") (group "selah"))
                        (create-directory "/var/lib/selah" 448 (owner "selah") (group "selah")))))
    (service-extension secret-service-type
      (lambda (c) (list (secret "/run/secrets/selah/admin" "selah" "selah" 256)
                        (secret "/run/secrets/selah/tmdb" "selah" "selah" 256)))))
   (%refuse-extensions "selah")
   (%refuse-extensions "selah")
   (list)))
```

## What selah needs from ruix

ruix's roadmap keeps a list, "What the apps need". From selah:

- ffmpeg as a package, for converting what browsers cannot play. Without it
  selah works, and plays only what the client can decode.
- Access to a GPU from a container, for converting 4K video in real time.
- The `wasm32-unknown-unknown` target, wasm-bindgen and Trunk, to build the web
  interface on ruix rather than ship it as prebuilt files.
