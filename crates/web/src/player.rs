//! Music, podcasts and audiobooks: the queue, and the bar that controls it.
//!
//! In the apps the native engine (`app/audio`) plays the queue. In a browser
//! an `<audio>` element does, one track at a time.

use std::time::Duration;

use gloo_timers::future::TimeoutFuture;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::A;
use leptos_router::hooks::use_location;
use selah_protocol::playback::{PlaybackMode, choose};
use selah_protocol::player::{Listening, PlayerState, QueueTrack, SignalPath};
use selah_protocol::{Chapter, Item};

use crate::{api, format, native};

/// How often progress is saved while playing.
const SAVE_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub struct Player {
    queue: RwSignal<Vec<Item>>,
    index: RwSignal<Option<usize>>,
    playing: RwSignal<bool>,
    position_ms: RwSignal<u64>,
    error: RwSignal<Option<String>>,
    signal_path: RwSignal<Option<SignalPath>>,
    element: NodeRef<html::Audio>,
    mode: RwSignal<PlaybackMode>,
    /// Where a converted stream started; its own clock starts at zero.
    offset_ms: RwSignal<u64>,
    listening: StoredValue<Listening>,
    /// Commands on their way to the native engine, and how often that number changed.
    asking: StoredValue<(u32, u64)>,
    native: bool,
}

impl Player {
    pub fn new() -> Self {
        let player = Self {
            queue: RwSignal::new(Vec::new()),
            index: RwSignal::new(None),
            playing: RwSignal::new(false),
            position_ms: RwSignal::new(0),
            error: RwSignal::new(None),
            signal_path: RwSignal::new(None),
            element: NodeRef::new(),
            mode: RwSignal::new(PlaybackMode::Direct),
            offset_ms: RwSignal::new(0),
            listening: StoredValue::new(Listening::default()),
            asking: StoredValue::new((0, 0)),
            native: native::available(),
        };
        if player.native {
            spawn_local(player.follow_engine());
        }
        let saver = set_interval_with_handle(
            move || {
                if player.playing.get_untracked() {
                    player.save_progress();
                }
            },
            SAVE_EVERY,
        );
        if let Ok(saver) = saver {
            on_cleanup(move || saver.clear());
        }
        player
    }

    pub fn current(self) -> Option<Item> {
        let index = self.index.get()?;
        self.queue.with(|q| q.get(index).cloned())
    }

    fn current_untracked(self) -> Option<Item> {
        let index = self.index.get_untracked()?;
        self.queue.with_untracked(|q| q.get(index).cloned())
    }

    pub fn is_current(self, id: &str) -> bool {
        self.index.get().is_some_and(|i| self.queue.with(|q| q.get(i).is_some_and(|item| item.id == id)))
    }

    fn duration_ms(self) -> Option<u64> {
        self.current()?.media?.duration_ms
    }

    /// Replace the queue and start at one of its items.
    pub fn play(self, items: Vec<Item>, index: usize, position_ms: u64) {
        self.save_progress();
        let items: Vec<Item> = items.into_iter().filter(|i| i.kind.is_audio() && i.is_playable()).collect();
        if items.is_empty() {
            return;
        }
        let index = index.min(items.len() - 1);
        self.queue.set(items);
        self.listening.update_value(Listening::new_queue);
        self.start(index, position_ms);
    }

    fn start(self, index: usize, position_ms: u64) {
        self.index.set(Some(index));
        self.position_ms.set(position_ms);
        self.listening.update_value(|l| l.begin(position_ms));
        self.error.set(None);
        if self.native {
            let queue: Vec<QueueTrack> = self.queue.with_untracked(|q| q.iter().map(track).collect());
            self.tell(native::play(queue, index, position_ms));
            self.playing.set(true);
            return;
        }
        if let Some(media) = self.current_untracked().and_then(|i| i.media) {
            self.mode.set(choose(&media, api::can_play));
        }
        self.load(position_ms);
    }

    /// Point the `<audio>` element at the current item.
    fn load(self, position_ms: u64) {
        let (Some(element), Some(item)) = (self.element.get_untracked(), self.current_untracked()) else {
            return;
        };
        let mode = self.mode.get_untracked();
        let direct = mode == PlaybackMode::Direct;
        self.offset_ms.set(if direct { 0 } else { position_ms });
        element.set_src(&api::stream(&item.id, mode, position_ms));
        if direct && position_ms > 0 {
            element.set_current_time(position_ms as f64 / 1000.0);
        }
        // Refusals arrive as an `error` event too.
        let _ = element.play();
    }

    fn tell(self, request: impl Future<Output = Result<(), String>> + 'static) {
        self.asking.update_value(|(waiting, changes)| (*waiting, *changes) = (*waiting + 1, *changes + 1));
        spawn_local(async move {
            let result = request.await;
            self.asking
                .update_value(|(waiting, changes)| (*waiting, *changes) = (*waiting - 1, *changes + 1));
            if let Err(error) = result {
                self.error.set(Some(error));
            }
        });
    }

    pub fn toggle(self) {
        if self.index.get_untracked().is_none() {
            return;
        }
        let play = !self.playing.get_untracked();
        if !play {
            self.save_progress();
        }
        if self.native {
            self.playing.set(play);
            self.tell(native::set_playing(play));
        } else if let Some(element) = self.element.get_untracked() {
            let _ = if play { element.play().map(|_| ()) } else { element.pause() };
        }
    }

    pub fn pause(self) {
        if self.playing.get_untracked() {
            self.toggle();
        }
    }

    pub fn skip_to(self, index: usize) {
        if index >= self.queue.with_untracked(Vec::len) {
            return;
        }
        self.save_progress();
        if self.native {
            self.index.set(Some(index));
            self.position_ms.set(0);
            self.listening.update_value(|l| l.begin(0));
            self.tell(native::skip_to(index));
        } else {
            self.start(index, 0);
        }
    }

    pub fn next(self) {
        if let Some(index) = self.index.get_untracked() {
            self.skip_to(index + 1);
        }
    }

    /// Back to the start of the track, or to the one before if it has only just begun.
    pub fn previous(self) {
        match self.index.get_untracked() {
            Some(index) if index > 0 && self.position_ms.get_untracked() < 3000 => self.skip_to(index - 1),
            Some(_) => self.seek(0),
            None => {}
        }
    }

    pub fn seek(self, position_ms: u64) {
        self.position_ms.set(position_ms);
        if self.native {
            self.tell(native::seek(position_ms));
        } else if self.mode.get_untracked() == PlaybackMode::Direct {
            if let Some(element) = self.element.get_untracked() {
                element.set_current_time(position_ms as f64 / 1000.0);
            }
        } else {
            self.load(position_ms);
        }
    }

    pub fn stop(self) {
        self.save_progress();
        if self.native {
            self.tell(native::stop());
        } else if let Some(element) = self.element.get_untracked() {
            let _ = element.pause();
            let _ = element.remove_attribute("src");
        }
        self.playing.set(false);
        self.index.set(None);
        self.queue.set(Vec::new());
    }

    fn save_progress(self) {
        let position = self.position_ms.get_untracked();
        let mut worth_it = false;
        self.listening.update_value(|l| worth_it = l.is_worth_saving(position));
        if let (true, Some(index)) = (worth_it, self.index.get_untracked()) {
            self.save(index, position, false);
        }
    }

    /// Only for what is worth resuming, and not for music.
    fn save(self, index: usize, position_ms: u64, finished: bool) {
        let item = self.queue.with_untracked(|q| q.get(index).filter(|i| i.kind.is_resumable()).cloned());
        let Some(item) = item else { return };
        spawn_local(async move {
            let _ = api::set_progress(&item.id, position_ms, finished).await;
        });
    }

    fn ended(self) {
        let position = self.position_ms.get_untracked();
        if let Some(index) = self.index.get_untracked() {
            self.save(index, position, true);
        }
        // So that closing the player does not save it as unfinished after all.
        self.listening.update_value(|l| l.begin(position));
        match self.index.get_untracked() {
            Some(index) if index + 1 < self.queue.with_untracked(Vec::len) => self.start(index + 1, 0),
            _ => self.playing.set(false),
        }
    }

    fn failed(self) {
        if self.index.get_untracked().is_none() {
            return;
        }
        // The browser claimed it could play the file and could not: let the server convert it.
        if self.mode.get_untracked() == PlaybackMode::Direct {
            self.mode.set(PlaybackMode::Transcode);
            self.load(self.position_ms.get_untracked());
        } else {
            self.playing.set(false);
            self.error.set(Some("This cannot be played here.".into()));
        }
    }

    /// The native engine moves through the queue by itself, without gaps. Keep up with it.
    async fn follow_engine(self) {
        loop {
            TimeoutFuture::new(if self.playing.get_untracked() { 250 } else { 1000 }).await;
            let asked = self.asking.get_value();
            if self.index.get_untracked().is_none() || asked.0 > 0 {
                continue;
            }
            let Ok(state) = native::state().await else { continue };
            // An answer from before the last command would undo it here.
            if !state.busy && self.asking.get_value() == asked {
                self.apply(state);
            }
        }
    }

    fn apply(self, state: PlayerState) {
        let before = self.index.get_untracked();
        let mut finished = Vec::new();
        self.listening.update_value(|l| finished = l.newly_finished(&state.finished));
        for index in &finished {
            self.save(*index, 0, true);
        }
        if state.index != before && state.index.is_some() {
            // Skipped from outside, such as Android's media controls.
            if before.is_some_and(|index| !state.finished.contains(&index)) {
                self.save_progress();
            }
            self.index.set(state.index);
            self.listening.update_value(|l| l.begin(0));
        } else if before.is_some_and(|index| finished.contains(&index)) {
            // So that closing the player does not save it as unfinished after all.
            self.listening.update_value(|l| l.begin(state.position_ms));
        }
        self.playing.set(state.playing);
        self.position_ms.set(state.position_ms);
        if self.signal_path.with_untracked(|p| *p != state.signal_path) {
            self.signal_path.set(state.signal_path);
        }
        if state.error.is_some() {
            self.error.set(state.error);
        }
    }
}

fn track(item: &Item) -> QueueTrack {
    QueueTrack {
        id: item.id.clone(),
        url: api::stream(&item.id, PlaybackMode::Direct, 0),
        title: item.title.clone(),
        artist: item.byline.clone(),
        artwork_url: Some(api::poster(&item.id)),
        duration_ms: item.media.as_ref().and_then(|m| m.duration_ms),
        replay_gain: item.media.as_ref().and_then(|m| m.replay_gain),
    }
}

#[component]
pub fn PlayerBar() -> impl IntoView {
    let player = expect_context::<Player>();
    let path = use_location().pathname;
    let watching = Memo::new(move |_| path.with(|p| p.starts_with("/watch/")));
    Effect::new(move |_| {
        // A film and music at once help nobody.
        if watching.get() {
            player.pause();
        }
    });
    let hidden = move || player.index.with(Option::is_none) || watching.get();
    let position = move || player.position_ms.get();
    let chapter = move || {
        let chapters: Vec<Chapter> = player.current()?.media?.chapters;
        chapters.into_iter().rev().find(|c| c.start_ms <= player.position_ms.get()).map(|c| c.title)
    };
    view! {
        // Rendered even when hidden, because the element has to be there to be started.
        <audio
            node_ref=player.element
            on:play=move |_| player.playing.set(true)
            on:pause=move |_| player.playing.set(false)
            on:ended=move |_| player.ended()
            on:error=move |_| player.failed()
            on:timeupdate=move |_| {
                if let Some(e) = player.element.get_untracked() {
                    player.position_ms.set(player.offset_ms.get_untracked() + (e.current_time() * 1000.0) as u64);
                }
            }
        ></audio>
        <footer class="player" class:hidden=hidden>
            <div class="now">
                {move || {
                    player
                        .current()
                        .map(|item| {
                            let target = item.parent_id.clone().unwrap_or_else(|| item.id.clone());
                            view! {
                                <A href=format!("/item/{target}")>
                                    <crate::widgets::Poster item=item.clone() />
                                    <span>
                                        <strong>{item.title.clone()}</strong>
                                        <small>{format::subtitle(&item)}</small>
                                    </span>
                                </A>
                            }
                        })
                }}
            </div>
            <div class="controls">
                <div class="buttons">
                    <button on:click=move |_| player.previous() title="Previous ( [ )" aria-label="Previous">"⏮"</button>
                    <button
                        class="main"
                        on:click=move |_| player.toggle()
                        title="Play or pause (space)"
                        aria-label=move || if player.playing.get() { "Pause" } else { "Play" }
                    >
                        {move || if player.playing.get() { "⏸" } else { "▶" }}
                    </button>
                    <button on:click=move |_| player.next() title="Next ( ] )" aria-label="Next">"⏭"</button>
                </div>
                <div class="seek">
                    <time>{move || format::clock(position())}</time>
                    <input
                        type="range"
                        min="0"
                        max=move || player.duration_ms().unwrap_or(0).to_string()
                        prop:value=move || position().to_string()
                        aria-label="Position"
                        on:change=move |e| {
                            if let Ok(to) = event_target_value(&e).parse() {
                                player.seek(to);
                            }
                        }
                    />
                    <time>{move || player.duration_ms().map(format::clock)}</time>
                </div>
            </div>
            <div class="extra">
                {move || player.error.get().map(|message| view! { <small class="error" role="alert">{message}</small> })}
                {move || chapter().map(|title| view! { <small>{title}</small> })}
                {move || player.signal_path.get().map(|path| view! { <SignalPathNote path /> })}
                <Quality player />
                <button on:click=move |_| player.stop() title="Stop" aria-label="Stop">"✕"</button>
            </div>
        </footer>
    }
}

/// In a browser: what the file is. The browser does not say what becomes of it.
#[component]
fn Quality(player: Player) -> impl IntoView {
    move || {
        if player.native {
            return None;
        }
        let description = player.current()?.media?.audio.first()?.describe();
        let converted = player.mode.get() != PlaybackMode::Direct;
        let text = if converted { format!("{description}, converted") } else { description };
        Some(view! { <small class="quality">{text}</small> })
    }
}

/// In the apps: the whole way from the file to the device.
#[component]
fn SignalPathNote(path: SignalPath) -> impl IntoView {
    let output = format!("{} {} kHz", path.sample_format, f64::from(path.sample_rate) / 1000.0);
    let detail = std::iter::once(format!("File: {}", path.source.describe()))
        .chain(path.processing.iter().cloned())
        .chain([format!("Output: {output} to {}", path.device)])
        .collect::<Vec<_>>()
        .join("\n");
    view! {
        <small class="quality" class:perfect=path.bit_perfect title=detail>
            {path.source.describe()}
            {if path.bit_perfect { " · bit-perfect".to_owned() } else { format!(" → {output}") }}
        </small>
    }
}
