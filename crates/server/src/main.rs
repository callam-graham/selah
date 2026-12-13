use std::future::Future;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use selah_metadata::Providers;
use selah_server::config::{Args, Listen, read_secret};
use selah_server::media::Transcoder;
use selah_server::scanner::{self, Scanner};
use selah_server::store::Store;
use selah_server::{App, auth, router};
use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

/// How long streams in progress may take to end. ruix waits ten seconds before it kills a service.
const GRACE: Duration = Duration::from_secs(3);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_env("SELAH_LOG").unwrap_or_else(|_| {
        // symphonia warns about every MP4 and MP3 it has to look twice at.
        EnvFilter::new("warn,selah_server=info,selah_media=info,selah_metadata=info,symphonia_core=error")
    });
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(std::io::stderr).init();

    let mut args = Args::parse();
    args.check()?;
    let tmdb_key = args.tmdb_key_file.as_deref().map(read_secret).transpose()?;
    tokio::fs::create_dir_all(&args.data)
        .await
        .with_context(|| format!("creating {}", args.data.display()))?;
    // It holds password hashes.
    std::fs::set_permissions(&args.data, std::fs::Permissions::from_mode(0o700))
        .with_context(|| format!("making {} private", args.data.display()))?;

    let store = Store::open(&args.data.join("db")).await?;
    auth::bootstrap(&store, &args.admin_name, args.admin_password_file.as_deref()).await?;
    let ids: Vec<String> = args.libraries.iter().map(|l| l.id.clone()).collect();
    store.forget_other_libraries(&ids).await?;

    let providers = Providers::new(selah_metadata::Config {
        tmdb_key,
        language: args.language,
        user_agent: args.user_agent,
    })?;
    let app = Arc::new(App {
        name: args.name,
        libraries: args.libraries,
        data: args.data,
        store,
        providers,
        scanner: Scanner::default(),
        transcoder: args.ffmpeg.map(Transcoder::new),
        logins: auth::Logins::new()?,
    });
    let router = router(app.clone(), args.web)?;

    let interval = (args.scan_hours > 0).then(|| Duration::from_secs(args.scan_hours * 3600));
    tokio::spawn(scanner::run(app, interval, args.offline));

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        tokio::select! { _ = terminate.recv() => {}, _ = interrupt.recv() => {} }
        tracing::info!("stopping");
        let _ = stop.send(true);
    });
    let wait = |mut stopped: tokio::sync::watch::Receiver<bool>| async move {
        let _ = stopped.wait_for(|s| *s).await;
    };

    let shutdown = wait(stopped.clone());
    let server: std::pin::Pin<Box<dyn Future<Output = std::io::Result<()>> + Send>> = match &args.listen {
        Listen::Tcp(address) => {
            let listener =
                TcpListener::bind(address).await.with_context(|| format!("listening on {address}"))?;
            tracing::info!("listening on http://{}", listener.local_addr()?);
            Box::pin(axum::serve(listener, router).with_graceful_shutdown(shutdown).into_future())
        }
        Listen::Unix(path) => {
            let listener = bind_unix(path).with_context(|| format!("listening on {}", path.display()))?;
            tracing::info!("listening on {}", path.display());
            Box::pin(axum::serve(listener, router).with_graceful_shutdown(shutdown).into_future())
        }
    };
    tokio::select! {
        result = server => result?,
        // Someone is in the middle of a film; they can reconnect.
        () = async { wait(stopped).await; tokio::time::sleep(GRACE).await } => {}
    }
    Ok(())
}

fn bind_unix(path: &Path) -> std::io::Result<UnixListener> {
    // Left by a server that was killed. Anything that is not a socket stays.
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    // The proxy runs as another account. Who can reach the socket is up to its
    // directory, and everything but the sign-in needs a session anyway.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    Ok(listener)
}
