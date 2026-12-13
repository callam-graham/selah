use gloo_timers::future::TimeoutFuture;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use selah_protocol::player::{AudioSettings, GainMode};
use selah_protocol::{
    AwayDisk, Library, LibraryKind, NewUser, PasswordChange, PodcastResult, ScanStatus, User,
};

use crate::widgets::ErrorNote;
use crate::{Session, api, native};

#[component]
pub fn SettingsPage() -> impl IntoView {
    let session = expect_context::<Session>();
    let server = LocalResource::new(api::server);
    view! {
        <h1>"Settings"</h1>
        {native::available().then(|| view! { <Audio /> })}
        <Show when=move || session.is_admin()>
            <Scanning />
            <Podcasts />
            <Users />
        </Show>
        <Account />
        <Keys />
        <p class="technical">
            {move || server.get().and_then(Result::ok).map(|s| format!("{} · selah {}", s.name, s.version))}
        </p>
    }
}

/// See `keys.rs`, and the video page for its own.
#[component]
fn Keys() -> impl IntoView {
    let keys = [
        ("/", "Search"),
        ("h", "Home"),
        (",", "Settings"),
        ("Esc", "Back"),
        ("↑ ↓ ← →", "Move"),
        ("Enter", "Open, or play"),
        ("Space", "Pause or go on"),
        ("[ ]", "Previous and next track"),
    ];
    view! {
        <section>
            <h2>"Keys"</h2>
            <dl class="keys">
                {keys.map(|(key, does)| view! { <dt><kbd>{key}</kbd></dt><dd>{does}</dd> }).into_iter().collect_view()}
            </dl>
        </section>
    }
}

/// Choices for the apps' audio engine.
#[component]
fn Audio() -> impl IntoView {
    let devices = LocalResource::new(native::devices);
    let settings = RwSignal::new(AudioSettings::default());
    let error = RwSignal::new(None::<String>);
    spawn_local(async move {
        match native::settings().await {
            Ok(s) => settings.set(s),
            Err(e) => error.set(Some(e)),
        }
    });
    let change = move |f: &dyn Fn(&mut AudioSettings)| {
        settings.update(|s| f(s));
        let new = settings.get_untracked();
        spawn_local(async move { error.set(native::set_settings(new).await.err()) });
    };
    view! {
        <section>
            <h2>"Audio"</h2>
            <label>
                "Output"
                <select on:change=move |e| {
                    let value = event_target_value(&e);
                    change(&|s| s.device = Some(value.clone()).filter(|v| !v.is_empty()));
                }>
                    <option value="" selected=move || settings.with(|s| s.device.is_none())>"System default"</option>
                    {move || {
                        devices
                            .get()
                            .and_then(Result::ok)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|d| {
                                let id = d.id.clone();
                                let name = if d.direct { format!("{} (direct)", d.name) } else { d.name };
                                view! {
                                    <option value=d.id selected=move || settings.with(|s| s.device.as_ref() == Some(&id))>
                                        {name}
                                    </option>
                                }
                            })
                            .collect_view()
                    }}
                </select>
            </label>
            <p class="hint">
                "A direct device gets the file's own samples at the file's own rate. No other program can use it meanwhile."
            </p>
            <label>
                "ReplayGain"
                <select on:change=move |e| {
                    let mode = match event_target_value(&e).as_str() {
                        "track" => GainMode::Track,
                        "album" => GainMode::Album,
                        _ => GainMode::Off,
                    };
                    change(&|s| s.gain_mode = mode);
                }>
                    {[("off", "Off", GainMode::Off), ("album", "By album", GainMode::Album), ("track", "By track", GainMode::Track)]
                        .map(|(value, name, mode)| {
                            view! {
                                <option value=value selected=move || settings.with(|s| s.gain_mode == mode)>{name}</option>
                            }
                        })
                        .collect_view()}
                </select>
            </label>
            <label>
                "Volume"
                <input
                    type="range"
                    min="0"
                    max="100"
                    prop:value=move || (settings.with(|s| s.volume) * 100.0).round().to_string()
                    on:change=move |e| {
                        if let Ok(v) = event_target_value(&e).parse::<f32>() {
                            change(&|s| s.volume = v / 100.0);
                        }
                    }
                />
            </label>
            <p class="hint">"At full volume and without ReplayGain, the samples are not changed."</p>
            {move || error.get().map(|message| view! { <ErrorNote message /> })}
        </section>
    }
}

#[component]
fn Scanning() -> impl IntoView {
    let status = RwSignal::new(ScanStatus::default());
    let error = RwSignal::new(None::<String>);
    let alive = StoredValue::new(());
    spawn_local(async move {
        // Until the page is left.
        while alive.try_get_value().is_some() {
            match api::scan_status().await {
                Ok(new) => {
                    status.try_set(new);
                }
                Err(message) => {
                    error.try_set(Some(message));
                }
            }
            TimeoutFuture::new(2000).await;
        }
    });
    let forget = move |disk: AwayDisk| {
        let question = format!(
            "Forget the disk at {}? Its items are removed from {}. No files are touched.",
            disk.path, disk.library_name
        );
        if window().confirm_with_message(&question) == Ok(true) {
            spawn_local(async move { error.set(api::forget_disk(disk).await.err()) });
        }
    };
    let away = Memo::new(move |_| status.with(|s| s.away.clone()));
    view! {
        <section>
            <h2>"Libraries"</h2>
            <p>
                {move || {
                    status
                        .with(|s| {
                            if s.running { format!("{}…", s.activity) } else { format!("{} items found.", s.items_found) }
                        })
                }}
            </p>
            <button
                disabled=move || status.with(|s| s.running)
                on:click=move |_| spawn_local(async move { error.set(api::start_scan().await.err()) })
            >
                "Scan now"
            </button>
            {move || error.get().map(|message| view! { <ErrorNote message /> })}
            <Show when=move || away.with(|a| !a.is_empty())>
                <p class="hint">"These disks are away. Their items are kept until they are back."</p>
                <ul class="rows">
                    {move || {
                        away.get()
                            .into_iter()
                            .map(|disk| {
                                view! {
                                    <li class="row">
                                        <span></span>
                                        <span>{disk.path.clone()} " " <small>{disk.library_name.clone()}</small></span>
                                        <button on:click=move |_| forget(disk.clone())>"Forget"</button>
                                    </li>
                                }
                            })
                            .collect_view()
                    }}
                </ul>
            </Show>
            <LeftOut />
            <Show when=move || status.with(|s| !s.problems.is_empty())>
                <details>
                    <summary>{move || format!("Problems ({})", status.with(|s| s.problems.len()))}</summary>
                    <ul class="problems">
                        {move || status.with(|s| s.problems.clone()).into_iter().map(|p| view! { <li>{p}</li> }).collect_view()}
                    </ul>
                </details>
            </Show>
        </section>
    }
}

/// Libraries that are no longer in the configuration, and what is kept of them.
#[component]
fn LeftOut() -> impl IntoView {
    let version = RwSignal::new(0);
    let libraries = LocalResource::new(move || {
        version.track();
        api::left_out_libraries()
    });
    let error = RwSignal::new(None::<String>);
    let forget = move |library: Library| {
        let question = format!(
            "Forget {}? What was watched and heard in it, and its podcast subscriptions, cannot be brought back. \
             No files are touched.",
            library.name
        );
        if window().confirm_with_message(&question) != Ok(true) {
            return;
        }
        spawn_local(async move {
            error.set(api::forget_library(&library.id).await.err());
            version.update(|v| *v += 1);
        });
    };
    let found = move || libraries.get().and_then(Result::ok).unwrap_or_default();
    view! {
        <Show when=move || !found().is_empty()>
            <p class="hint">"These are not in the server's configuration. They are kept in case they come back."</p>
            <ul class="rows">
                {move || {
                    found()
                        .into_iter()
                        .map(|library| {
                            view! {
                                <li class="row">
                                    <span></span>
                                    <span>
                                        {library.name.clone()} " "
                                        <small>{format!("{} · items: {}", library.kind.default_name(), library.item_count)}</small>
                                    </span>
                                    <button on:click=move |_| forget(library.clone())>"Forget"</button>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </Show>
        {move || error.get().map(|message| view! { <ErrorNote message /> })}
    }
}

#[component]
fn Podcasts() -> impl IntoView {
    let libraries = LocalResource::new(api::libraries);
    let library = move || {
        let all = libraries.get()?.ok()?;
        all.into_iter().find(|l| l.kind == LibraryKind::Podcasts).map(|l| l.id)
    };
    let text = RwSignal::new(String::new());
    let results = RwSignal::new(Vec::<PodcastResult>::new());
    let message = RwSignal::new(None::<Result<String, String>>);
    let subscribe = move |url: String| {
        let Some(library) = library() else { return };
        message.set(None);
        spawn_local(async move {
            let result = api::subscribe(library, url).await;
            message.set(Some(result.map(|p| format!("Subscribed to {}.", p.title))));
        });
    };
    let submit = move |event: SubmitEvent| {
        event.prevent_default();
        let text = text.get_untracked().trim().to_owned();
        if text.starts_with("http://") || text.starts_with("https://") {
            subscribe(text);
            return;
        }
        spawn_local(async move {
            match api::search_podcasts(&text).await {
                Ok(found) => results.set(found),
                Err(e) => message.set(Some(Err(e))),
            }
        });
    };
    view! {
        <Show when=move || library().is_some()>
            <section>
                <h2>"Podcasts"</h2>
                <form class="inline" on:submit=submit>
                    <input placeholder="Name, or a feed's address" aria-label="Podcast" bind:value=text required />
                    <button>"Find"</button>
                </form>
                {move || {
                    message
                        .get()
                        .map(|m| match m {
                            Ok(text) => view! { <p role="status">{text}</p> }.into_any(),
                            Err(message) => view! { <ErrorNote message /> }.into_any(),
                        })
                }}
                <ul class="rows">
                    <For each=move || results.get() key=|r| r.feed_url.clone() let:result>
                        <li class="row">
                            {result.artwork_url.clone().map(|url| view! { <img src=url alt="" loading="lazy" /> })}
                            <span><strong>{result.title.clone()}</strong> <small>{result.author.clone()}</small></span>
                            <button on:click=move |_| subscribe(result.feed_url.clone())>"Subscribe"</button>
                        </li>
                    </For>
                </ul>
            </section>
        </Show>
    }
}

#[component]
fn Users() -> impl IntoView {
    let session = expect_context::<Session>();
    let version = RwSignal::new(0);
    let users = LocalResource::new(move || {
        version.track();
        api::users()
    });
    let name = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let admin = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let create = move |event: SubmitEvent| {
        event.prevent_default();
        let new = NewUser {
            name: name.get_untracked(),
            password: password.get_untracked(),
            admin: admin.get_untracked(),
        };
        spawn_local(async move {
            let result = api::create_user(&new).await;
            if result.is_ok() {
                name.set(String::new());
                password.set(String::new());
                admin.set(false);
                version.update(|v| *v += 1);
            }
            error.set(result.err());
        });
    };
    let remove = move |user: User| {
        let sure =
            window().confirm_with_message(&format!("Delete {} and what they have watched?", user.name));
        if sure != Ok(true) {
            return;
        }
        spawn_local(async move {
            error.set(api::delete_user(&user.id).await.err());
            version.update(|v| *v += 1);
        });
    };
    view! {
        <section>
            <h2>"People"</h2>
            <ul class="rows">
                {move || {
                    let me = session.0.with(|u| u.as_ref().map(|u| u.id.clone()));
                    users
                        .get()
                        .and_then(Result::ok)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|user| {
                            let removable = Some(&user.id) != me.as_ref();
                            let target = user.clone();
                            view! {
                                <li class="row">
                                    <span></span>
                                    <span>
                                        {user.name.clone()} " "
                                        {user.admin.then(|| view! { <small>"administrator"</small> })}
                                    </span>
                                    {removable
                                        .then(|| view! { <button on:click=move |_| remove(target.clone())>"Delete"</button> })}
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
            <form class="inline" on:submit=create>
                <input placeholder="Name" aria-label="Name" autocomplete="off" bind:value=name required />
                <input
                    type="password"
                    placeholder="Password"
                    aria-label="Password"
                    autocomplete="new-password"
                    minlength="8"
                    bind:value=password
                    required
                />
                <label class="check"><input type="checkbox" bind:checked=admin /> "Administrator"</label>
                <button>"Add"</button>
            </form>
            {move || error.get().map(|message| view! { <ErrorNote message /> })}
        </section>
    }
}

#[component]
fn Account() -> impl IntoView {
    let session = expect_context::<Session>();
    let current = RwSignal::new(String::new());
    let new = RwSignal::new(String::new());
    let message = RwSignal::new(None::<Result<(), String>>);
    let change = move |event: SubmitEvent| {
        event.prevent_default();
        let change = PasswordChange { current: current.get_untracked(), new: new.get_untracked() };
        spawn_local(async move {
            let result = api::change_password(&change).await;
            if result.is_ok() {
                current.set(String::new());
                new.set(String::new());
            }
            message.set(Some(result));
        });
    };
    let player = expect_context::<crate::player::Player>();
    let sign_out = move |_| {
        player.stop();
        spawn_local(async move {
            api::logout().await;
            session.0.set(None);
        });
    };
    view! {
        <section>
            <h2>{move || session.0.with(|u| u.as_ref().map(|u| u.name.clone()))}</h2>
            <form class="inline" on:submit=change>
                <input
                    type="password"
                    placeholder="Current password"
                    aria-label="Current password"
                    autocomplete="current-password"
                    bind:value=current
                    required
                />
                <input
                    type="password"
                    placeholder="New password"
                    aria-label="New password"
                    autocomplete="new-password"
                    minlength="8"
                    bind:value=new
                    required
                />
                <button>"Change password"</button>
            </form>
            {move || {
                message
                    .get()
                    .map(|m| match m {
                        Ok(()) => view! { <p role="status">"Changed. Other devices have to sign in again."</p> }.into_any(),
                        Err(message) => view! { <ErrorNote message /> }.into_any(),
                    })
            }}
            <button on:click=sign_out>"Sign out"</button>
        </section>
    }
}
