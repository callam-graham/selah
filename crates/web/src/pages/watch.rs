//! Plays a film, an episode or a home video.
//!
//! Space pauses, left and right move ten seconds, `f` is full screen, Escape goes back.

use std::time::Duration;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_navigate, use_params_map, use_query_map};
use selah_protocol::playback::{PlaybackMode, choose};
use selah_protocol::{Item, ItemDetail};

use crate::widgets::{ErrorNote, Loaded};
use crate::{api, format, keys};

const STEP_MS: u64 = 10_000;
/// This close to the end is the credits.
const FINISHED_AT: f64 = 0.95;

#[component]
pub fn WatchPage() -> impl IntoView {
    let params = use_params_map();
    let detail = LocalResource::new(move || {
        let id = params.with(|p| p.get("id").unwrap_or_default());
        async move { api::item(&id).await }
    });
    view! { <Loaded resource=detail view=|d: ItemDetail| view! { <Video item=d.item /> } /> }
}

#[component]
fn Video(item: Item) -> impl IntoView {
    let element = NodeRef::<html::Video>::new();
    let duration = item.media.as_ref().and_then(|m| m.duration_ms);
    let mode = RwSignal::new(item.media.as_ref().map_or(PlaybackMode::Direct, |m| choose(m, api::can_play)));
    let from = use_query_map().with_untracked(|q| q.get("from").and_then(|f| f.parse::<u64>().ok()));
    let resume = item.progress.as_ref().filter(|p| !p.finished).map_or(0, |p| p.position_ms);
    let first = from.unwrap_or(resume);
    let offset = RwSignal::new(0);
    let position = RwSignal::new(first);
    let playing = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let idle = RwSignal::new(false);
    let id = StoredValue::new(item.id.clone());

    let load = move |at: u64| {
        let Some(video) = element.get_untracked() else { return };
        let mode = mode.get_untracked();
        let direct = mode == PlaybackMode::Direct;
        offset.set(if direct { 0 } else { at });
        position.set(at);
        video.set_src(&api::stream(&id.get_value(), mode, at));
        if direct && at > 0 {
            video.set_current_time(at as f64 / 1000.0);
        }
        let _ = video.play();
    };
    Effect::new(move |_| {
        if element.get().is_some() {
            load(first);
        }
    });
    let seek = move |to: u64| {
        let to = duration.map_or(to, |d| to.min(d.saturating_sub(1000)));
        if mode.get_untracked() != PlaybackMode::Direct {
            load(to);
        } else if let Some(video) = element.get_untracked() {
            video.set_current_time(to as f64 / 1000.0);
            position.set(to);
        }
    };
    let toggle = move || {
        if let Some(video) = element.get_untracked() {
            let _ = if video.paused() { video.play().map(|_| ()) } else { video.pause() };
        }
    };
    let full_screen = move || {
        let document = document();
        if document.fullscreen_element().is_some() {
            document.exit_fullscreen();
        } else if let Some(root) = document.document_element() {
            let _ = root.request_fullscreen();
        }
    };
    let save = move || {
        let at = position.get_untracked();
        let finished = duration.is_some_and(|d| at as f64 > d as f64 * FINISHED_AT);
        let id = id.get_value();
        async move {
            // Opening a film and leaving at once should not lose the place in it.
            if at != first {
                let _ = api::set_progress(&id, at, finished).await;
            }
        }
    };

    let navigate = use_navigate();
    let back = move || {
        if document().fullscreen_element().is_some() {
            document().exit_fullscreen();
        }
        let (navigate, id) = (navigate.clone(), id.get_value());
        // Saved first, so that the next page offers to resume from here.
        spawn_local(async move {
            save().await;
            navigate(&format!("/item/{id}"), Default::default());
        });
    };
    let back_key = back.clone();
    let listener = window_event_listener(ev::keydown, move |event| {
        // The slider is an input too, but its arrow keys do the same thing here.
        if keys::is_typing(&event) && !event.key().starts_with("Arrow") && event.key() != " " {
            return;
        }
        match event.key().as_str() {
            " " | "k" => toggle(),
            "ArrowLeft" => seek(position.get_untracked().saturating_sub(STEP_MS)),
            "ArrowRight" => seek(position.get_untracked() + STEP_MS),
            "f" => full_screen(),
            "Escape" => back_key(),
            _ => return,
        }
        event.prevent_default();
    });
    let saver = set_interval_with_handle(
        move || {
            if playing.get_untracked() {
                spawn_local(save());
            }
        },
        Duration::from_secs(10),
    );
    // Hide the controls once the mouse has been still for a while.
    let quiet = StoredValue::new(0u32);
    let wake = move || {
        idle.set(false);
        quiet.set_value(0);
    };
    let stillness = set_interval_with_handle(
        move || {
            quiet.update_value(|n| *n += 1);
            if quiet.get_value() >= 3 && playing.get_untracked() {
                idle.set(true);
            }
        },
        Duration::from_secs(1),
    );
    on_cleanup(move || {
        spawn_local(save());
        listener.remove();
        for timer in [saver, stillness].into_iter().flatten() {
            timer.clear();
        }
    });

    let how = move || match mode.get() {
        PlaybackMode::Direct => "Original",
        PlaybackMode::Remux => "Original video, converted audio",
        PlaybackMode::Transcode => "Converted",
    };
    view! {
        <div class="watch" class:idle=idle on:mousemove=move |_| wake() on:touchstart=move |_| wake()>
            <video
                node_ref=element
                on:click=move |_| toggle()
                on:dblclick=move |_| full_screen()
                on:play=move |_| playing.set(true)
                on:pause=move |_| {
                    playing.set(false);
                    spawn_local(save());
                }
                on:timeupdate=move |_| {
                    if let Some(video) = element.get_untracked() {
                        position.set(offset.get_untracked() + (video.current_time() * 1000.0) as u64);
                    }
                }
                on:error=move |_| {
                    if mode.get_untracked() == PlaybackMode::Transcode {
                        error.set(Some("This cannot be played here. The server needs ffmpeg to convert it.".into()));
                    } else {
                        mode.set(PlaybackMode::Transcode);
                        load(position.get_untracked());
                    }
                }
            ></video>
            {move || error.get().map(|message| view! { <ErrorNote message /> })}
            <div class="over top">
                <button on:click=move |_| back() aria-label="Back" title="Back (Escape)">"←"</button>
                <strong>{item.title.clone()}</strong>
                <small>{how}</small>
            </div>
            <div class="over bottom">
                <button on:click=move |_| toggle() aria-label=move || if playing.get() { "Pause" } else { "Play" }>
                    {move || if playing.get() { "⏸" } else { "▶" }}
                </button>
                <time>{move || format::clock(position.get())}</time>
                <input
                    type="range"
                    min="0"
                    max=duration.unwrap_or(0).to_string()
                    prop:value=move || position.get().to_string()
                    aria-label="Position"
                    on:change=move |e| {
                        if let Ok(to) = event_target_value(&e).parse() {
                            seek(to);
                        }
                    }
                />
                <time>{duration.map(format::clock)}</time>
                <button on:click=move |_| full_screen() aria-label="Full screen" title="Full screen (f)">"⛶"</button>
            </div>
        </div>
    }
}
