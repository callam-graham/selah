//! The whole server over HTTP, on a temporary library and database. No network.

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use selah_metadata::Providers;
use selah_protocol::Progress;
use selah_server::config::LibraryConfig;
use selah_server::scanner::{self, Scanner};
use selah_server::store::{Art, Row, Store};
use selah_server::{App, AppState, auth, router};
use serde_json::{Value, json};
use tower::ServiceExt;

struct Server {
    app: AppState,
    router: Router,
    dir: tempfile::TempDir,
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

fn write(path: &Path, contents: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// One second of silence.
fn wav() -> Vec<u8> {
    let data = vec![0; 8000 * 2];
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // PCM
    out.extend(1u16.to_le_bytes()); // mono
    out.extend(8000u32.to_le_bytes());
    out.extend(16000u32.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("media/Movies/Alien (1979)/Alien (1979).mkv"), b"0123456789");
    write(&root.join("media/Movies/Alien (1979)/poster.jpg"), b"jpeg");
    write(&root.join("media/Movies/The Thing (1982).mkv"), b"x");
    write(&root.join("media/Shows/The Wire (2002)/Season 01/The Wire S01E01 - The Target.mkv"), b"x");
    write(&root.join("media/Shows/The Wire (2002)/Season 01/The Wire S01E02.mkv"), b"x");
    write(&root.join("media/Music/Miles Davis/Kind of Blue (1959)/01 - So What.wav"), &wav());
    write(&root.join("password"), b"correct horse\n");
    write(&root.join("web/index.html"), b"<html><script>go()</script></html>");

    let mut store = Store::open(&root.join("data/db")).await.unwrap();
    auth::bootstrap(&store, "admin", Some(&root.join("password"))).await.unwrap();
    let library = |spec: &str| format!("{}{}", spec, root.join("media").display());
    let mut libraries: Vec<LibraryConfig> = ["movies=", "shows=", "music="]
        .iter()
        .zip(["Movies", "Shows", "Music"])
        .map(|(kind, sub)| format!("{}/{sub}", library(kind)).parse().unwrap())
        .collect();
    store.adopt_libraries(&mut libraries).await.unwrap();
    let app = Arc::new(App {
        name: "test".into(),
        libraries,
        data: root.join("data"),
        store,
        providers: Providers::new(selah_metadata::Config {
            tmdb_key: None,
            language: "en-US".into(),
            user_agent: "test".into(),
        })
        .unwrap(),
        scanner: Scanner::default(),
        transcoder: None,
        logins: auth::Logins::new().unwrap(),
    });
    scanner::scan_all(&app, true).await;
    assert_eq!(app.scanner.status().problems, Vec::<String>::new());
    let router = router(app.clone(), Some(root.join("web"))).unwrap();
    Server { app, router, dir }
}

impl Server {
    async fn send(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: Option<Value>) -> Reply {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = match body {
            Some(json) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let response = self.router.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.unwrap().to_bytes().to_vec(),
        }
    }

    /// Sign in; returns the `Authorization` header and the media token.
    async fn login(&self, name: &str, password: &str) -> (String, String) {
        let body = json!({"username": name, "password": password, "device": "test"});
        let reply = self.send("POST", "/api/login", &[], Some(body)).await;
        assert_eq!(reply.status, StatusCode::OK);
        let json = reply.json();
        (format!("Bearer {}", json["token"].as_str().unwrap()), json["media_token"].as_str().unwrap().into())
    }

    async fn get(&self, uri: &str, auth: &str) -> Reply {
        self.send("GET", uri, &[("authorization", auth)], None).await
    }

    /// As after a start without one of the libraries.
    async fn leave_out(&mut self, id: &str) {
        self.router = Router::new();
        let app = Arc::get_mut(&mut self.app).expect("nothing else uses it");
        app.libraries.retain(|l| l.id != id);
        app.store.adopt_libraries(&mut app.libraries).await.unwrap();
        self.router = router(self.app.clone(), None).unwrap();
    }

    async fn find(&self, title: &str, auth: &str) -> Value {
        let query = title.replace(' ', "%20");
        let found = self.get(&format!("/api/search?q={query}"), auth).await.json();
        found
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["title"] == title)
            .cloned()
            .unwrap_or_else(|| panic!("no {title}"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn browsing_a_library() {
    let s = server().await;
    let (auth, _) = s.login("Admin", "correct horse").await;

    let libraries = s.get("/api/libraries", &auth).await.json();
    let counts: Vec<_> = libraries.as_array().unwrap().iter().map(|l| (&l["id"], &l["item_count"])).collect();
    assert_eq!(json!(counts), json!([["movies", 2], ["tv-shows", 1], ["music", 1]]));

    let page = s.get("/api/libraries/movies/items?limit=1", &auth).await.json();
    assert_eq!((&page["items"][0]["title"], &page["total"]), (&json!("Alien"), &json!(2)));
    let page = s.get("/api/libraries/movies/items?limit=1&offset=1", &auth).await.json();
    assert_eq!(page["items"][0]["title"], "The Thing");
    assert_eq!(s.get("/api/libraries/nope/items", &auth).await.status, StatusCode::NOT_FOUND);

    let show = s.find("The Wire", &auth).await;
    let show = s.get(&format!("/api/items/{}", show["id"].as_str().unwrap()), &auth).await.json();
    assert_eq!(show["children"][0]["title"], "Season 1");
    let season =
        s.get(&format!("/api/items/{}", show["children"][0]["id"].as_str().unwrap()), &auth).await.json();
    let titles: Vec<_> = season["children"].as_array().unwrap().iter().map(|e| &e["title"]).collect();
    assert_eq!(titles, ["The Target", "Episode 2"]);
    assert_eq!(season["ancestors"][0]["title"], "The Wire");

    let track = s.find("So What", &auth).await;
    assert_eq!(track["byline"], "Miles Davis");
    assert_eq!(track["media"]["duration_ms"], 1000);
    assert_eq!(track["media"]["audio"][0]["lossless"], true);

    let home = s.get("/api/home", &auth).await.json();
    assert_eq!(home["latest"].as_array().unwrap().len(), 3);
    assert_eq!(s.get("/api/search?q=%20", &auth).await.json(), json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn files_and_images() {
    let s = server().await;
    let (auth, media_token) = s.login("admin", "correct horse").await;
    let id = s.find("Alien", &auth).await["id"].as_str().unwrap().to_owned();
    let file = format!("/media/{id}/file");

    let whole = s.get(&file, &auth).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, &b"0123456789"[..]));
    assert_eq!(whole.headers[header::CONTENT_TYPE], "application/octet-stream");
    let part = s.send("GET", &file, &[("authorization", &auth), ("range", "bytes=2-4")], None).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, &b"234"[..]));
    assert_eq!(part.headers[header::CONTENT_RANGE], "bytes 2-4/10");

    // The media token reads media, and nothing else.
    assert_eq!(s.send("GET", &format!("{file}?t={media_token}"), &[], None).await.status, StatusCode::OK);
    assert_eq!(s.send("GET", &file, &[], None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.send("GET", &format!("{file}?t=wrong"), &[], None).await.status, StatusCode::UNAUTHORIZED);
    let as_bearer = format!("Bearer {media_token}");
    assert_eq!(s.get("/api/me", &as_bearer).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        s.send("GET", &format!("/api/me?t={media_token}"), &[], None).await.status,
        StatusCode::UNAUTHORIZED
    );

    let poster = s.get(&format!("/images/{id}/poster"), &auth).await;
    assert_eq!((poster.status, poster.body.as_slice()), (StatusCode::OK, &b"jpeg"[..]));
    assert_eq!(poster.headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(s.get(&format!("/images/{id}/backdrop"), &auth).await.status, StatusCode::NOT_FOUND);
    // There is no ffmpeg here.
    assert_eq!(s.get(&format!("/media/{id}/stream"), &auth).await.status, StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_survives_a_scan() {
    let s = server().await;
    let (auth, _) = s.login("admin", "correct horse").await;
    let id = s.find("Alien", &auth).await["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/items/{id}/progress");
    let headers = [("authorization", auth.as_str())];
    let update = json!({"position_ms": 60_000, "finished": false});
    assert_eq!(s.send("POST", &uri, &headers, Some(update)).await.status, StatusCode::NO_CONTENT);

    // Another film appears and one goes away.
    let movies = s.dir.path().join("media/Movies");
    write(&movies.join("Solaris (1972).mkv"), b"x");
    std::fs::remove_file(movies.join("The Thing (1982).mkv")).unwrap();
    scanner::scan_all(&s.app, true).await;

    let page = s.get("/api/libraries/movies/items", &auth).await.json();
    let titles: Vec<_> = page["items"].as_array().unwrap().iter().map(|i| &i["title"]).collect();
    assert_eq!(titles, ["Alien", "Solaris"]);
    assert_eq!(page["items"][0]["progress"]["position_ms"], 60_000);
    let home = s.get("/api/home", &auth).await.json();
    assert_eq!(home["continue_watching"][0]["title"], "Alien");

    // A disk that is not mounted does not empty the library.
    std::fs::rename(&movies, s.dir.path().join("media/elsewhere")).unwrap();
    scanner::scan_all(&s.app, true).await;
    assert_eq!(s.app.scanner.status().problems.len(), 1);
    assert_eq!(s.get("/api/libraries/movies/items", &auth).await.json()["total"], 2);

    let finished = json!({"position_ms": 0, "finished": true});
    s.send("POST", &uri, &headers, Some(finished)).await;
    assert_eq!(s.get("/api/home", &auth).await.json()["continue_watching"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn users_and_sessions() {
    let s = server().await;
    for (uri, method) in
        [("/api/me", "GET"), ("/api/libraries", "GET"), ("/api/scan", "POST"), ("/api/users", "GET")]
    {
        assert_eq!(s.send(method, uri, &[], None).await.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    for (name, password) in [("admin", "wrong horse"), ("nobody", "correct horse")] {
        let body = json!({"username": name, "password": password, "device": "test"});
        assert_eq!(s.send("POST", "/api/login", &[], Some(body)).await.status, StatusCode::UNAUTHORIZED);
    }

    // The browser's way in: the cookie.
    let body = json!({"username": "admin", "password": "correct horse", "device": "test"});
    let reply = s.send("POST", "/api/login", &[("x-forwarded-proto", "https")], Some(body)).await;
    let cookie = reply.headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("HttpOnly; SameSite=Strict; Secure"), "{cookie}");
    let cookie = cookie.split(';').next().unwrap().to_owned();
    assert_eq!(s.send("GET", "/api/me", &[("cookie", &cookie)], None).await.json()["name"], "admin");

    let (admin, _) = s.login("admin", "correct horse").await;
    let headers = [("authorization", admin.as_str())];
    let new = json!({"name": "Guest", "password": "long enough", "admin": false});
    let guest = s.send("POST", "/api/users", &headers, Some(new.clone())).await.json();
    assert_eq!(s.send("POST", "/api/users", &headers, Some(new)).await.status, StatusCode::CONFLICT);
    let short = json!({"name": "Other", "password": "short", "admin": false});
    assert_eq!(s.send("POST", "/api/users", &headers, Some(short)).await.status, StatusCode::BAD_REQUEST);

    let (guest_auth, _) = s.login("guest", "long enough").await;
    assert_eq!(s.get("/api/libraries", &guest_auth).await.status, StatusCode::OK);
    assert_eq!(s.get("/api/users", &guest_auth).await.status, StatusCode::FORBIDDEN);

    // A new password signs out the other devices.
    let (other_device, _) = s.login("guest", "long enough").await;
    let change = json!({"current": "long enough", "new": "even longer"});
    let guest_headers = [("authorization", guest_auth.as_str())];
    let reply = s.send("POST", "/api/me/password", &guest_headers, Some(change)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(s.get("/api/me", &guest_auth).await.status, StatusCode::OK);
    assert_eq!(s.get("/api/me", &other_device).await.status, StatusCode::UNAUTHORIZED);

    let uri = format!("/api/users/{}", guest["id"].as_str().unwrap());
    assert_eq!(s.send("DELETE", &uri, &headers, None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(s.get("/api/me", &guest_auth).await.status, StatusCode::UNAUTHORIZED);

    s.send("POST", "/api/logout", &headers, None).await;
    assert_eq!(s.get("/api/me", &admin).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_web_interface_and_other_origins() {
    let s = server().await;
    for uri in ["/", "/library/movies"] {
        let page = s.send("GET", uri, &[], None).await;
        assert_eq!(page.status, StatusCode::OK, "{uri}");
        assert_eq!(page.headers[header::CACHE_CONTROL], "no-cache");
        assert!(page.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("'sha256-"));
    }
    assert_eq!(s.send("GET", "/api/nope", &[], None).await.status, StatusCode::NOT_FOUND);

    let allowed = |r: &Reply| r.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).cloned();
    let app = s.send("GET", "/api/server", &[("origin", "tauri://localhost")], None).await;
    assert_eq!(allowed(&app).unwrap(), "tauri://localhost");
    let stranger = s.send("GET", "/api/server", &[("origin", "https://example.org")], None).await;
    assert_eq!(allowed(&stranger), None);
}

/// Started again with other libraries, as `main` does it.
async fn adopt(store: &mut Store, specs: &[&str]) -> Vec<String> {
    let mut libraries: Vec<LibraryConfig> = specs.iter().map(|s| s.parse().unwrap()).collect();
    store.adopt_libraries(&mut libraries).await.unwrap();
    libraries.into_iter().map(|l| l.id).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_a_disk_and_a_library() {
    let mut s = server().await;
    let (auth, _) = s.login("admin", "correct horse").await;
    let headers = [("authorization", auth.as_str())];
    let id = s.find("Alien", &auth).await["id"].as_str().unwrap().to_owned();
    let progress = json!({"position_ms": 60_000, "finished": false});
    s.send("POST", &format!("/api/items/{id}/progress"), &headers, Some(progress)).await;
    let total = async |s: &Server| s.get("/api/libraries/movies/items", &auth).await.json()["total"].clone();

    // The film's folder was a disk, and is not mounted.
    let disk = s.dir.path().join("media/Movies/Alien (1979)");
    s.app.store.set_disks("movies", std::slice::from_ref(&disk), &[]).await.unwrap();
    std::fs::remove_dir_all(&disk).unwrap();
    for _ in 0..2 {
        scanner::scan_all(&s.app, true).await;
        assert_eq!(total(&s).await, 2);
    }
    let status = s.get("/api/scan", &auth).await.json();
    assert_eq!(status["away"][0]["path"], disk.to_str().unwrap());

    let forget = json!({"path": status["away"][0]["path"]});
    let reply = s.send("POST", "/api/libraries/movies/forget-disk", &headers, Some(forget)).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    // A scan that was under way does not bring it back.
    s.app.store.set_disks("movies", &[], std::slice::from_ref(&disk)).await.unwrap();
    scanner::scan_all(&s.app, true).await;
    assert_eq!(total(&s).await, 1);
    assert_eq!(s.get("/api/scan", &auth).await.json()["away"], json!([]));

    // A library in use is not forgotten; one that was left out is, with its artwork.
    let uri = "/api/left-out-libraries/movies";
    assert_eq!(s.send("DELETE", uri, &headers, None).await.status, StatusCode::NOT_FOUND);
    let film = s.find("The Thing", &auth).await["id"].as_str().unwrap().to_owned();
    let place = Progress { position_ms: 60_000, finished: false, updated_at: 1 };
    s.app.store.set_progress("someone", &film, place).await.unwrap();
    let mut row = s.app.store.item(&film).await.unwrap().unwrap();
    let art = s.app.artwork_dir().join("x.jpg");
    write(&art, b"jpeg");
    row.poster = Some(Art::Downloaded("x.jpg".into()));
    s.app.store.put_items(&[row]).await.unwrap();
    s.leave_out("movies").await;
    let left_out = s.get("/api/left-out-libraries", &auth).await.json();
    assert_eq!(left_out, json!([{"id": "movies", "name": "Movies", "kind": "movies", "item_count": 1}]));
    assert_eq!(s.send("DELETE", uri, &headers, None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(s.get("/api/left-out-libraries", &auth).await.json(), json!([]));
    assert!(!art.exists());
    assert!(s.app.store.library_rows("movies").await.unwrap().is_empty());
    assert!(s.app.store.progress("someone", &[&film]).await.unwrap().is_empty());
    assert_eq!(s.get("/api/libraries", &auth).await.json()[0]["item_count"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_keeps_its_items_when_it_is_renamed_or_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("db")).await.unwrap();
    assert_eq!(adopt(&mut store, &["podcasts=/p", "movies=/m"]).await, ["podcasts", "movies"]);
    let podcast: Row = serde_json::from_value(json!({
        "id": "abc", "library_id": "podcasts", "kind": "podcast", "origin": "feed",
        "sort": "cast", "search": "cast", "added_at": 1, "feed_url": "https://example.org/feed",
        "local": {"title": "Cast", "genres": [], "external_ids": {}},
    }))
    .unwrap();
    store.put_items(&[podcast]).await.unwrap();

    assert_eq!(adopt(&mut store, &["podcasts:To Hear=/p"]).await, ["podcasts"]);
    assert!(store.item("abc").await.unwrap().is_some());

    // Out of sight while it is left out, and back with it.
    adopt(&mut store, &["movies=/m"]).await;
    assert!(store.item("abc").await.unwrap().is_none());
    assert!(store.items(&["abc".into()]).await.unwrap().is_empty());
    assert!(store.search("cast", 10).await.unwrap().is_empty());
    adopt(&mut store, &["podcasts:To Hear=/p"]).await;
    assert_eq!(store.search("cast", 10).await.unwrap().len(), 1);
    assert_eq!(store.items(&["abc".into()]).await.unwrap().len(), 1);
}
