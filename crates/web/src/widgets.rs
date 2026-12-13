//! Pieces that several pages use.

use leptos::prelude::*;
use leptos_router::components::A;
use selah_protocol::{Item, ItemKind};

use crate::{api, format};

/// An item's poster, or its initial when it has none.
#[component]
pub fn Poster(item: Item) -> impl IntoView {
    let initial: String = item.title.chars().find(|c| c.is_alphanumeric()).into_iter().collect();
    // These are shown without their own picture if the thing they belong to has one.
    let inherits = matches!(
        item.kind,
        ItemKind::Track
            | ItemKind::Season
            | ItemKind::Episode
            | ItemKind::PodcastEpisode
            | ItemKind::AudiobookPart
    );
    let failed = RwSignal::new(!(item.has_poster || inherits));
    let shape = match item.kind {
        ItemKind::Episode | ItemKind::HomeVideo => "poster wide",
        ItemKind::Movie | ItemKind::Show | ItemKind::Season | ItemKind::Audiobook => "poster tall",
        _ => "poster",
    };
    let source = api::poster(&item.id);
    view! {
        <div class=shape>
            <Show
                when=move || !failed.get()
                fallback=move || view! { <span aria-hidden="true">{initial.clone()}</span> }
            >
                <img src=source.clone() alt="" loading="lazy" on:error=move |_| failed.set(true) />
            </Show>
        </div>
    }
}

/// How far into something someone is.
#[component]
pub fn ProgressLine(item: Item) -> impl IntoView {
    let duration = item.media.as_ref().and_then(|m| m.duration_ms);
    let part = item.progress.and_then(|p| {
        if p.finished { Some(100.0) } else { Some(p.position_ms as f64 / duration? as f64 * 100.0) }
    });
    part.filter(|p| *p > 0.0).map(|p| {
        view! { <div class="progress"><div style:width=format!("{p:.1}%")></div></div> }
    })
}

#[component]
pub fn Card(item: Item) -> impl IntoView {
    let subtitle = format::subtitle(&item);
    view! {
        <A href=format!("/item/{}", item.id) attr:class="card">
            <Poster item=item.clone() />
            <ProgressLine item=item.clone() />
            <strong>{item.title.clone()}</strong>
            <small>{subtitle}</small>
        </A>
    }
}

#[component]
pub fn Grid(#[prop(into)] items: Signal<Vec<Item>>) -> impl IntoView {
    view! {
        <div class="grid">
            <For each=move || items.get() key=|i| i.id.clone() let:item>
                <Card item=item />
            </For>
        </div>
    }
}

#[component]
pub fn ErrorNote(message: String) -> impl IntoView {
    view! { <p class="error" role="alert">{message}</p> }
}

/// What a page shows while it loads, when it fails, and when it has loaded.
#[component]
pub fn Loaded<T, V>(resource: LocalResource<Result<T, String>>, view: fn(T) -> V) -> impl IntoView
where
    T: Clone + Send + Sync + 'static,
    V: IntoView + 'static,
{
    move || match resource.get() {
        None => view! { <p class="loading">"…"</p> }.into_any(),
        Some(Err(message)) => view! { <ErrorNote message /> }.into_any(),
        Some(Ok(value)) => view(value).into_any(),
    }
}
