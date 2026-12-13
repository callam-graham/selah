use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_params_map;
use selah_protocol::Item;

use crate::api;
use crate::widgets::{ErrorNote, Grid};

#[component]
pub fn LibraryPage() -> impl IntoView {
    let params = use_params_map();
    let id = Memo::new(move |_| params.with(|p| p.get("id").unwrap_or_default()));
    let items = RwSignal::new(Vec::<Item>::new());
    let total = RwSignal::new(None::<u64>);
    let error = RwSignal::new(None::<String>);

    let more = move || {
        let library = id.get_untracked();
        let offset = items.with_untracked(Vec::len);
        spawn_local(async move {
            let result = api::library_items(&library, offset).await;
            // The user may have gone to another library meanwhile, or asked twice.
            if id.try_get_untracked() != Some(library) || items.with_untracked(Vec::len) != offset {
                return;
            }
            match result {
                Ok(page) => {
                    total.set(Some(page.total));
                    items.update(|i| i.extend(page.items));
                }
                Err(message) => error.set(Some(message)),
            }
        });
    };
    Effect::new(move |_| {
        id.track();
        items.set(Vec::new());
        total.set(None);
        error.set(None);
        more();
    });
    let libraries = LocalResource::new(api::libraries);
    let name = move || {
        let libraries = libraries.get()?.ok()?;
        libraries.into_iter().find(|l| l.id == id.get()).map(|l| l.name)
    };
    view! {
        <h1>{name} " " <small>{move || total.get()}</small></h1>
        {move || error.get().map(|message| view! { <ErrorNote message /> })}
        {move || (total.get() == Some(0)).then(|| view! { <p class="empty">"This library is empty."</p> })}
        <Grid items />
        <Show when=move || total.get().is_some_and(|t| (items.with(Vec::len) as u64) < t)>
            <button class="more" on:click=move |_| more()>"Show more"</button>
        </Show>
    }
}
