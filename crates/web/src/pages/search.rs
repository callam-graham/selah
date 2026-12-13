use std::time::Duration;

use leptos::html;
use leptos::leptos_dom::helpers::debounce;
use leptos::prelude::*;

use crate::widgets::Grid;
use crate::{api, format};
use selah_protocol::{Item, ItemKind};

#[component]
pub fn SearchPage() -> impl IntoView {
    let text = RwSignal::new(String::new());
    let input = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(input) = input.get() {
            let _ = input.focus();
        }
    });
    let results = LocalResource::new(move || {
        let text = text.get();
        async move { if text.trim().is_empty() { Ok(Vec::new()) } else { api::search(&text).await } }
    });
    let type_ = debounce(Duration::from_millis(200), move |value: String| text.set(value));
    let groups = move || -> Vec<(ItemKind, Vec<Item>)> {
        let mut groups: Vec<(ItemKind, Vec<Item>)> = Vec::new();
        for item in results.get().and_then(Result::ok).unwrap_or_default() {
            match groups.iter_mut().find(|(kind, _)| *kind == item.kind) {
                Some((_, items)) => items.push(item),
                None => groups.push((item.kind, vec![item])),
            }
        }
        groups
    };
    let mut type_ = type_;
    view! {
        <h1 class="unseen">"Search"</h1>
        <input
            class="search"
            type="search"
            placeholder="Films, shows, artists, books…"
            aria-label="Search"
            node_ref=input
            on:input=move |e| type_(event_target_value(&e))
        />
        {move || {
            groups()
                .into_iter()
                .map(|(kind, items)| {
                    view! {
                        <section>
                            <h2>{format::kind_name(kind)}</h2>
                            <Grid items=Signal::stored(items) />
                        </section>
                    }
                })
                .collect_view()
        }}
        {move || {
            let nothing = results.get().is_some_and(|r| r.is_ok_and(|r| r.is_empty()));
            (nothing && !text.with(|t| t.trim().is_empty())).then(|| view! { <p class="empty">"Nothing by that name."</p> })
        }}
    }
}
