//! The JSON interface under `/api`.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use selah_protocol::{
    API_VERSION, ForgetDisk, Home, Item, ItemDetail, ItemKind, LatestRow, Library, LibraryKind, LoginRequest,
    NewUser, Page, PasswordChange, PodcastResult, Progress, ProgressUpdate, ScanStatus, ServerInfo,
    Subscribe, User,
};
use serde::Deserialize;

use crate::auth::{self, Admin, Auth};
use crate::error::{Error, Result};
use crate::store::now_ms;
use crate::{AppState, podcasts};

/// Less than this is not worth resuming.
const RESUME_FROM_MS: u64 = 10_000;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/server", get(server))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/me", get(me))
        .route("/me/password", post(change_password))
        .route("/users", get(users).post(create_user))
        .route("/users/{id}", delete(delete_user))
        .route("/home", get(home))
        .route("/libraries", get(libraries))
        .route("/libraries/{id}/items", get(library_items))
        .route("/libraries/{id}/forget-disk", post(forget_disk))
        .route("/left-out-libraries", get(left_out_libraries))
        .route("/left-out-libraries/{id}", delete(forget_library))
        .route("/items/{id}", get(item))
        .route("/items/{id}/progress", post(progress))
        .route("/search", get(search))
        .route("/scan", get(scan_status).post(start_scan))
        .route("/podcasts", post(subscribe))
        .route("/podcasts/search", get(search_podcasts))
        .route("/podcasts/{id}", delete(unsubscribe))
        .fallback(|| async { Error::not_found() })
}

async fn server(State(app): State<AppState>) -> Json<ServerInfo> {
    Json(ServerInfo {
        name: app.name.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        api_version: API_VERSION,
    })
}

async fn login(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<LoginRequest>,
) -> Result<impl IntoResponse> {
    let response = auth::login(&app, request).await?;
    let cookie = auth::session_cookie(&headers, &response.token, auth::COOKIE_AGE_S);
    Ok(([(header::SET_COOKIE, cookie)], Json(response)))
}

async fn logout(State(app): State<AppState>, headers: HeaderMap, auth: Auth) -> Result<impl IntoResponse> {
    app.store.delete_session(&auth.session).await?;
    Ok(([(header::SET_COOKIE, auth::session_cookie(&headers, "", 0))], StatusCode::NO_CONTENT))
}

async fn me(auth: Auth) -> Json<User> {
    Json(auth.user.public())
}

async fn change_password(
    State(app): State<AppState>,
    auth: Auth,
    Json(change): Json<PasswordChange>,
) -> Result<StatusCode> {
    auth::confirm_password(&app, &auth.user, change.current).await?;
    let replacement = auth::new_user(&auth.user.name, change.new, auth.user.admin).await?;
    let user = crate::store::UserRow { password_hash: replacement.password_hash, ..auth.user };
    app.store.put_user(&user).await?;
    app.store.delete_sessions(&user.id, Some(&auth.session)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn users(State(app): State<AppState>, _: Admin) -> Result<Json<Vec<User>>> {
    Ok(Json(app.store.users().await?.iter().map(|u| u.public()).collect()))
}

async fn create_user(State(app): State<AppState>, _: Admin, Json(new): Json<NewUser>) -> Result<Json<User>> {
    if app.store.user_by_name(new.name.trim()).await?.is_some() {
        return Err(Error::Client(StatusCode::CONFLICT, "There is already a user with that name.".into()));
    }
    let user = auth::new_user(&new.name, new.password, new.admin).await?;
    app.store.put_user(&user).await?;
    Ok(Json(user.public()))
}

async fn delete_user(
    State(app): State<AppState>,
    admin: Admin,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    // So there is always an administrator left.
    if admin.0.user.id == id {
        return Err(Error::bad_request("You cannot delete yourself."));
    }
    app.store.delete_user(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn library_list(app: &AppState) -> Result<Vec<Library>> {
    let mut out = Vec::new();
    for library in &app.libraries {
        out.push(Library {
            id: library.id.clone(),
            name: library.name.clone(),
            kind: library.kind,
            item_count: app.store.top_level_count(&library.id).await?,
        });
    }
    Ok(out)
}

async fn libraries(State(app): State<AppState>, _: Auth) -> Result<Json<Vec<Library>>> {
    Ok(Json(library_list(&app).await?))
}

async fn left_out_libraries(State(app): State<AppState>, _: Admin) -> Result<Json<Vec<Library>>> {
    Ok(Json(app.store.left_out_libraries().await?))
}

async fn forget_library(State(app): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<StatusCode> {
    let artwork = app.store.forget_library(&id).await?.ok_or_else(Error::not_found)?;
    for name in artwork {
        if let Err(error) = tokio::fs::remove_file(app.artwork_dir().join(&name)).await {
            tracing::info!("artwork {name} was not deleted: {error}");
        }
    }
    tracing::info!(library = id, "forgotten");
    Ok(StatusCode::NO_CONTENT)
}

async fn forget_disk(
    State(app): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Json(disk): Json<ForgetDisk>,
) -> Result<StatusCode> {
    app.library(&id).ok_or_else(Error::not_found)?;
    app.store.forget_disk(&id, &disk.path).await?;
    app.scanner.request();
    Ok(StatusCode::ACCEPTED)
}

async fn home(State(app): State<AppState>, auth: Auth) -> Result<Json<Home>> {
    let user = &auth.user.id;
    let resumable = app.store.in_progress(user, 50).await?;
    let mut rows = app.store.items(&resumable).await?;
    rows.retain(|r| r.kind.is_resumable());
    rows.truncate(20);
    let continue_watching = app.store.present(user, rows).await?;

    let mut latest = Vec::new();
    for library in &app.libraries {
        let kinds: &[ItemKind] = match library.kind {
            LibraryKind::Movies => &[ItemKind::Movie],
            LibraryKind::Shows => &[ItemKind::Show],
            LibraryKind::Music => &[ItemKind::Album],
            LibraryKind::HomeVideos => &[ItemKind::HomeVideo],
            LibraryKind::Podcasts => &[ItemKind::Podcast],
            LibraryKind::Audiobooks => &[ItemKind::Audiobook],
        };
        let rows = app.store.latest(&library.id, kinds, 20).await?;
        if !rows.is_empty() {
            latest.push(LatestRow {
                library_id: library.id.clone(),
                items: app.store.present(user, rows).await?,
            });
        }
    }
    Ok(Json(Home { continue_watching, libraries: library_list(&app).await?, latest }))
}

#[derive(Deserialize)]
struct PageQuery {
    #[serde(default)]
    offset: u64,
    limit: Option<u64>,
}

async fn library_items(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page>> {
    app.library(&id).ok_or_else(Error::not_found)?;
    let limit = page.limit.unwrap_or(100).clamp(1, 500);
    let (rows, total) = app.store.top_level(&id, page.offset.min(1 << 32), limit).await?;
    Ok(Json(Page { items: app.store.present(&auth.user.id, rows).await?, total }))
}

async fn item(State(app): State<AppState>, auth: Auth, Path(id): Path<String>) -> Result<Json<ItemDetail>> {
    let user = &auth.user.id;
    let row = app.store.item(&id).await?.ok_or_else(Error::not_found)?;
    let ancestors = app.store.ancestors(&row).await?;
    let children = app.store.children(&id).await?;
    let item = app.store.present(user, vec![row]).await?.remove(0);
    Ok(Json(ItemDetail {
        item,
        ancestors: app.store.present(user, ancestors).await?,
        children: app.store.present(user, children).await?,
    }))
}

async fn progress(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(update): Json<ProgressUpdate>,
) -> Result<StatusCode> {
    let row = app.store.item(&id).await?.ok_or_else(Error::not_found)?;
    let media = row.media().ok_or_else(|| Error::bad_request("That cannot be played."))?;
    let duration = media.duration_ms.unwrap_or(u64::MAX);
    let finished = update.finished;
    let position_ms =
        if finished || update.position_ms < RESUME_FROM_MS { 0 } else { update.position_ms.min(duration) };
    let progress = Progress { position_ms, finished, updated_at: now_ms() };
    app.store.set_progress(&auth.user.id, &id, progress).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
}

async fn search(
    State(app): State<AppState>,
    auth: Auth,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<Item>>> {
    let rows = app.store.search(&query.q, 100).await?;
    Ok(Json(app.store.present(&auth.user.id, rows).await?))
}

async fn scan_status(State(app): State<AppState>, _: Admin) -> Json<ScanStatus> {
    Json(app.scanner.status())
}

async fn start_scan(State(app): State<AppState>, _: Admin) -> StatusCode {
    app.scanner.request();
    StatusCode::ACCEPTED
}

async fn search_podcasts(
    State(app): State<AppState>,
    _: Auth,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<PodcastResult>>> {
    let found = app.providers.search_podcasts(&query.q).await;
    found.map(Json).map_err(|e| Error::bad_gateway(format!("The podcast directory did not answer: {e}")))
}

async fn subscribe(
    State(app): State<AppState>,
    admin: Admin,
    Json(new): Json<Subscribe>,
) -> Result<Json<Item>> {
    let library = app.library(&new.library_id).ok_or_else(Error::not_found)?;
    if library.kind != LibraryKind::Podcasts {
        return Err(Error::bad_request(format!("{} is not a library of podcasts.", library.name)));
    }
    let row = podcasts::subscribe(&app, &library.id, new.feed_url.trim()).await?;
    Ok(Json(app.store.present(&admin.0.user.id, vec![row]).await?.remove(0)))
}

async fn unsubscribe(State(app): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<StatusCode> {
    podcasts::unsubscribe(&app, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}
