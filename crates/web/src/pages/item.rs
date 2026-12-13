use leptos::prelude::*;
use leptos_router::components::A;
use leptos_router::hooks::use_params_map;
use selah_protocol::{Item, ItemDetail, ItemKind};

use crate::player::Player;
use crate::widgets::{Card, Loaded, Poster, ProgressLine};
use crate::{api, format};

#[component]
pub fn ItemPage() -> impl IntoView {
    let params = use_params_map();
    let detail = LocalResource::new(move || {
        let id = params.with(|p| p.get("id").unwrap_or_default());
        async move { api::item(&id).await }
    });
    view! { <Loaded resource=detail view=show /> }
}

fn show(detail: ItemDetail) -> impl IntoView {
    let ItemDetail { item, ancestors, children } = detail;
    crate::keys::focus_main_button();
    let facts = facts(&item, &children);
    let ratings = item.rating.map(|r| format!("★ {r:.1}"));
    let backdrop = std::iter::once(&item)
        .chain(ancestors.iter().rev())
        .find(|i| i.has_backdrop)
        .map(|i| view! { <div class="backdrop" style:background-image=format!("url('{}')", api::backdrop(&i.id))></div> });
    let byline = match item.kind {
        // The breadcrumb already says so.
        ItemKind::Season | ItemKind::Episode | ItemKind::PodcastEpisode | ItemKind::AudiobookPart => None,
        _ => item.byline.clone(),
    };
    view! {
        {backdrop}
        <article class="detail">
            <Poster item=item.clone() />
            <div>
                <p class="crumbs">
                    {ancestors
                        .into_iter()
                        .map(|a| view! { <A href=format!("/item/{}", a.id)>{a.title.clone()}</A> " / " })
                        .collect_view()}
                </p>
                <h1>{item.title.clone()}</h1>
                {byline.map(|b| view! { <p class="byline">{b}</p> })}
                <p class="facts">{ratings.into_iter().chain(facts).map(|f| view! { <span>{f}</span> }).collect_view()}</p>
                <Actions item=item.clone() children=children.clone() />
                {item.overview.clone().map(|text| view! { <p class="overview">{text}</p> })}
                <Technical item=item.clone() />
            </div>
        </article>
        <Chapters item=item.clone() />
        <Children children />
    }
}

fn facts(item: &Item, children: &[Item]) -> Vec<String> {
    let mut out = Vec::new();
    match (item.kind, &item.date) {
        (ItemKind::Episode | ItemKind::PodcastEpisode | ItemKind::HomeVideo, Some(date)) => {
            out.push(date.clone())
        }
        _ => out.extend(item.year.map(|y| y.to_string())),
    }
    let duration = item.media.as_ref().and_then(|m| m.duration_ms).or_else(|| {
        let all: Option<Vec<u64>> =
            children.iter().map(|c| c.media.as_ref().and_then(|m| m.duration_ms)).collect();
        all.map(|d| d.iter().sum()).filter(|d| *d > 0)
    });
    out.extend(duration.map(format::length));
    out.extend(item.genres.iter().take(4).cloned());
    out
}

/// Where in a list of parts to carry on: the part last played, or the one after if that is done.
fn resume_point(items: &[Item]) -> (usize, u64) {
    let last = items
        .iter()
        .enumerate()
        .filter_map(|(n, i)| Some((n, i.progress.as_ref()?)))
        .max_by_key(|(_, p)| p.updated_at);
    match last {
        Some((n, p)) if p.finished => (if n + 1 < items.len() { n + 1 } else { 0 }, 0),
        Some((n, p)) => (n, p.position_ms),
        None => (0, 0),
    }
}

#[component]
fn Actions(item: Item, children: Vec<Item>) -> impl IntoView {
    let player = expect_context::<Player>();
    if item.kind.is_video() && item.is_playable() {
        let resume =
            item.progress.as_ref().filter(|p| !p.finished && p.position_ms > 0).map(|p| p.position_ms);
        let link = format!("/watch/{}", item.id);
        let label = resume.map_or("Play".to_owned(), |ms| format!("Resume from {}", format::clock(ms)));
        return view! {
            <p class="actions">
                <A href=link.clone() attr:class="button main">{label}</A>
                {resume.map(|_| view! { <A href=format!("{link}?from=0") attr:class="button">"From the start"</A> })}
            </p>
        }
        .into_any();
    }
    let queue: Vec<Item> = if item.is_playable() { vec![item] } else { children };
    if !queue.iter().any(|i| i.kind.is_audio() && i.is_playable()) {
        return ().into_any();
    }
    // Episodes are listed newest first and are not parts of a whole.
    let ordered = queue[0].kind != ItemKind::PodcastEpisode || queue.len() == 1;
    let (index, position) = if ordered { resume_point(&queue) } else { (0, 0) };
    let resuming = index > 0 || position > 0;
    let label = match (ordered, resuming) {
        (false, _) => "Play the latest",
        (true, true) => "Resume",
        (true, false) => "Play",
    };
    let from_start = queue.clone();
    view! {
        <p class="actions">
            <button class="main" on:click=move |_| player.play(queue.clone(), index, position)>{label}</button>
            {resuming
                .then(|| {
                    view! { <button on:click=move |_| player.play(from_start.clone(), 0, 0)>"From the start"</button> }
                })}
        </p>
    }
    .into_any()
}

#[component]
fn Technical(item: Item) -> impl IntoView {
    let media = item.media?;
    let mut parts = Vec::new();
    if let Some(v) = &media.video {
        let size = v.width.zip(v.height).map(|(w, h)| format!(" {w}×{h}"));
        parts.push(format!("{}{}", v.codec.to_uppercase(), size.unwrap_or_default()));
    }
    parts.extend(media.audio.iter().take(3).map(|a| {
        let language = a.language.as_ref().map(|l| format!(" ({l})")).unwrap_or_default();
        format!("{}{language}", a.describe())
    }));
    parts.push(media.container.clone());
    if media.size > 0 {
        parts.push(format!("{:.1} MB", media.size as f64 / 1e6));
    }
    Some(view! { <p class="technical">{parts.join(" · ")}</p> })
}

#[component]
fn Chapters(item: Item) -> impl IntoView {
    let player = expect_context::<Player>();
    let chapters = item.media.as_ref().map(|m| m.chapters.clone()).unwrap_or_default();
    (!chapters.is_empty() && item.kind.is_audio()).then(|| {
        view! {
            <section>
                <h2>"Chapters"</h2>
                <ol class="rows">
                    {chapters
                        .into_iter()
                        .map(|c| {
                            let item = item.clone();
                            view! {
                                <li>
                                    <button class="row" on:click=move |_| player.play(vec![item.clone()], 0, c.start_ms)>
                                        <span></span>
                                        <span>{c.title}</span>
                                        <time>{format::clock(c.start_ms)}</time>
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()}
                </ol>
            </section>
        }
    })
}

#[component]
fn Children(children: Vec<Item>) -> impl IntoView {
    let kind = children.first()?.kind;
    if kind.is_audio() {
        return Some(view! { <TrackList tracks=children /> }.into_any());
    }
    if kind == ItemKind::Episode {
        return Some(
            view! {
                <ol class="rows">
                    {children.into_iter().map(|item| view! { <EpisodeRow item /> }).collect_view()}
                </ol>
            }
            .into_any(),
        );
    }
    Some(view! { <div class="grid">{children.into_iter().map(|item| view! { <Card item /> }).collect_view()}</div> }.into_any())
}

#[component]
fn EpisodeRow(item: Item) -> impl IntoView {
    view! {
        <li>
            <A href=format!("/item/{}", item.id) attr:class="row episode">
                <span class="number">{item.index}</span>
                <span>
                    <strong>{item.title.clone()}</strong>
                    {item.overview.clone().map(|o| view! { <small class="clamp">{o}</small> })}
                    <ProgressLine item=item.clone() />
                </span>
                <time>{item.media.as_ref().and_then(|m| m.duration_ms).map(format::length)}</time>
            </A>
        </li>
    }
}

#[component]
fn TrackList(tracks: Vec<Item>) -> impl IntoView {
    let player = expect_context::<Player>();
    let queue = StoredValue::new(tracks.clone());
    let discs = tracks.iter().filter_map(|t| t.group_index).max().unwrap_or(1) > 1;
    view! {
        <ol class="rows">
            {tracks
                .into_iter()
                .enumerate()
                .map(|(n, item)| {
                    let id = item.id.clone();
                    let resume = item.progress.as_ref().filter(|p| !p.finished).map_or(0, |p| p.position_ms);
                    let resume = if item.kind.is_resumable() { resume } else { 0 };
                    let number = match (item.kind, item.group_index, item.index) {
                        (ItemKind::PodcastEpisode, ..) => item.date.clone().unwrap_or_default(),
                        (_, Some(disc), Some(n)) if discs => format!("{disc}.{n}"),
                        (_, _, Some(n)) => n.to_string(),
                        _ => String::new(),
                    };
                    view! {
                        <li>
                            <button
                                class="row"
                                class:current=move || player.is_current(&id)
                                on:click=move |_| player.play(queue.get_value(), n, resume)
                            >
                                <span class="number">{number}</span>
                                <span>
                                    <strong>{item.title.clone()}</strong>
                                    {(item.kind == ItemKind::Track)
                                        .then(|| item.byline.clone().map(|b| view! { <small>{b}</small> }))}
                                    <ProgressLine item=item.clone() />
                                </span>
                                <time>{item.media.as_ref().and_then(|m| m.duration_ms).map(format::clock)}</time>
                            </button>
                        </li>
                    }
                })
                .collect_view()}
        </ol>
    }
}
