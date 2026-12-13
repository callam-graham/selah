//! Users, sessions, and who may do what.

use anyhow::{Context, anyhow};
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use axum::extract::{FromRequestParts, Query};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use selah_protocol::{LoginRequest, LoginResponse};
use serde::Deserialize;
use tokio::sync::Semaphore;

use crate::AppState;
use crate::error::{Error, Result};
use crate::store::{Session, UserRow, hash, now_ms};

pub const COOKIE: &str = "selah_session";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// A device that has not been used for this long has to sign in again.
const SESSION_MS: u64 = 90 * DAY_MS;
pub const MIN_PASSWORD: usize = 8;

/// 256 bits from the operating system, in hexadecimal.
pub fn random_token() -> anyhow::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no randomness: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Password checks are slow on purpose, and each uses 19 MiB. One at a time
/// limits both what an attacker can guess and what they can exhaust.
pub struct Logins {
    turn: Semaphore,
    /// Checked when there is no such user, so that the time taken does not say so.
    decoy: String,
}

impl Logins {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self { turn: Semaphore::new(1), decoy: hash_password_blocking(&random_token()?)? })
    }

    async fn verify(&self, password: String, stored: Option<String>) -> anyhow::Result<bool> {
        let _turn = self.turn.acquire().await?;
        let exists = stored.is_some();
        let stored = stored.unwrap_or_else(|| self.decoy.clone());
        let matches = tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
            let parsed =
                PasswordHash::new(&stored).map_err(|e| anyhow!("a stored password is damaged: {e}"))?;
            Ok(Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        })
        .await??;
        Ok(matches && exists)
    }
}

fn hash_password_blocking(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default().hash_password(password.as_bytes()).map_err(|e| anyhow!("hashing: {e}"))?;
    Ok(hash.to_string())
}

pub async fn hash_password(password: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || hash_password_blocking(&password)).await?
}

pub async fn new_user(name: &str, password: String, admin: bool) -> Result<UserRow> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(Error::bad_request("A user's name has 1 to 64 characters."));
    }
    if password.chars().count() < MIN_PASSWORD {
        return Err(Error::bad_request(format!("A password has at least {MIN_PASSWORD} characters.")));
    }
    Ok(UserRow {
        id: random_token()?[..16].to_owned(),
        name: name.to_owned(),
        lower_name: name.to_lowercase(),
        admin,
        password_hash: hash_password(password).await?,
    })
}

pub async fn login(app: &AppState, request: LoginRequest) -> Result<LoginResponse> {
    let user = app.store.user_by_name(request.username.trim()).await?;
    let stored = user.as_ref().map(|u| u.password_hash.clone());
    let valid = app.logins.verify(request.password, stored).await?;
    let Some(user) = user.filter(|_| valid) else {
        tracing::warn!("failed sign-in");
        return Err(Error::Client(StatusCode::UNAUTHORIZED, "That name and password do not match.".into()));
    };
    let (token, media_token) = (random_token()?, random_token()?);
    let now = now_ms();
    app.store.delete_sessions_before(now.saturating_sub(SESSION_MS)).await?;
    app.store
        .put_session(&Session {
            id: hash(&[&token]),
            media_hash: hash(&[&media_token]),
            user_id: user.id.clone(),
            device: request.device.chars().take(100).collect(),
            created_at: now,
            seen_at: now,
        })
        .await?;
    Ok(LoginResponse { user: user.public(), token, media_token })
}

/// Check a password a signed-in user has just typed again.
pub async fn confirm_password(app: &AppState, user: &UserRow, password: String) -> Result<()> {
    if app.logins.verify(password, Some(user.password_hash.clone())).await? {
        Ok(())
    } else {
        Err(Error::Client(StatusCode::FORBIDDEN, "That is not your current password.".into()))
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// `Secure` when the browser reached the proxy over HTTPS.
pub fn session_cookie(headers: &HeaderMap, token: &str, max_age_s: u64) -> String {
    let https = headers.get("x-forwarded-proto").is_some_and(|p| p == "https");
    let secure = if https { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; Max-Age={max_age_s}; HttpOnly; SameSite=Strict{secure}")
}

pub const COOKIE_AGE_S: u64 = SESSION_MS / 1000;

/// A signed-in user.
pub struct Auth {
    pub user: UserRow,
    pub session: String,
}

/// A signed-in administrator.
pub struct Admin(pub Auth);

/// Someone who may read media and images: a signed-in user, or a holder of
/// the media token, which is in the query because media elements cannot send headers.
pub struct MediaAuth;

#[derive(Deserialize)]
struct MediaToken {
    t: Option<String>,
}

async fn session_user(app: &AppState, session: Session) -> Result<Auth> {
    let now = now_ms();
    if now.saturating_sub(session.seen_at) > SESSION_MS {
        app.store.delete_session(&session.id).await?;
        return Err(Error::unauthorized());
    }
    let user = app.store.user(&session.user_id).await?.ok_or_else(Error::unauthorized)?;
    let id = session.id.clone();
    if now.saturating_sub(session.seen_at) > DAY_MS {
        app.store.put_session(&Session { seen_at: now, ..session }).await?;
    }
    Ok(Auth { user, session: id })
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self> {
        let bearer = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let token = bearer.or_else(|| cookie(&parts.headers)).ok_or_else(Error::unauthorized)?;
        let session = app.store.session(&hash(&[token])).await?.ok_or_else(Error::unauthorized)?;
        session_user(app, session).await
    }
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self> {
        let auth = Auth::from_request_parts(parts, app).await?;
        if auth.user.admin {
            Ok(Self(auth))
        } else {
            Err(Error::Client(StatusCode::FORBIDDEN, "Only an administrator can do that.".into()))
        }
    }
}

impl FromRequestParts<AppState> for MediaAuth {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self> {
        let query = Query::<MediaToken>::try_from_uri(&parts.uri).ok();
        if let Some(token) = query.and_then(|q| q.0.t) {
            let session =
                app.store.session_by_media(&hash(&[&token])).await?.ok_or_else(Error::unauthorized)?;
            session_user(app, session).await?;
            return Ok(Self);
        }
        Auth::from_request_parts(parts, app).await.map(|_| Self)
    }
}

/// Create the administrator if there are no users yet.
pub async fn bootstrap(
    store: &crate::store::Store,
    name: &str,
    password_file: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    if !store.users().await?.is_empty() {
        return Ok(());
    }
    let file = password_file.context(
        "there are no users yet: give --admin-password-file a file with a password for the administrator",
    )?;
    let password = crate::config::read_secret(file)?;
    let user = new_user(name, password, true).await.map_err(|e| match e {
        Error::Client(_, message) => anyhow!("{}: {message}", file.display()),
        Error::Internal(e) => e,
    })?;
    store.put_user(&user).await?;
    tracing::info!("created the administrator {:?}", user.name);
    Ok(())
}
