use leptos::prelude::*;
use leptos_router::components::A;
use selah_protocol::Home;

use crate::api;
use crate::widgets::{Card, Loaded};

#[component]
pub fn HomePage() -> impl IntoView {
    let home = LocalResource::new(api::home);
    view! { <Loaded resource=home view=show /> }
}

fn show(home: Home) -> impl IntoView {
    let row = |title: String, link: Option<String>, items: Vec<selah_protocol::Item>| {
        view! {
            <section>
                <h2>
                    {match link {
                        Some(link) => view! { <A href=link>{title}</A> }.into_any(),
                        None => title.into_any(),
                    }}
                </h2>
                <div class="shelf">{items.into_iter().map(|item| view! { <Card item /> }).collect_view()}</div>
            </section>
        }
    };
    let empty = home.latest.is_empty();
    let latest = home
        .latest
        .into_iter()
        .map(|l| {
            let name = home.libraries.iter().find(|x| x.id == l.library_id).map(|x| x.name.clone());
            row(name.unwrap_or_default(), Some(format!("/library/{}", l.library_id)), l.items)
        })
        .collect_view();
    view! {
        <h1 class="unseen">"Home"</h1>
        {(!home.continue_watching.is_empty()).then(|| row("Carry on".into(), None, home.continue_watching))}
        {latest}
        {empty
            .then(|| {
                view! { <p class="empty">"Nothing yet. The first scan may still be running; Settings shows how it is going."</p> }
            })}
    }
}
