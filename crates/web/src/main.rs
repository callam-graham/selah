//! The web interface. It is served by the server, and bundled in the desktop and Android apps.

mod api;
mod format;
mod keys;
mod native;
mod pages;
mod player;
mod widgets;

use leptos::prelude::*;
use leptos_router::components::{A, Route, Router, Routes};
use leptos_router::hooks::use_location;
use leptos_router::path;
use selah_protocol::User;

use crate::player::{Player, PlayerBar};

/// Who is signed in. Pages below the sign-in can rely on there being someone.
#[derive(Clone, Copy)]
pub struct Session(pub RwSignal<Option<User>>);

impl Session {
    pub fn is_admin(self) -> bool {
        self.0.with(|u| u.as_ref().is_some_and(|u| u.admin))
    }
}

fn main() {
    console_error_panic_hook::set_once();
    mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let session = Session(RwSignal::new(None));
    provide_context(session);
    // Asks the server once; afterwards the sign-in page and sign-out set the session.
    let checked = LocalResource::new(move || async move {
        if let Ok(user) = api::me().await {
            session.0.set(Some(user));
        }
    });
    view! {
        <Show when=move || checked.get().is_some() fallback=|| view! { <p class="loading">"…"</p> }>
            <Show when=move || session.0.with(Option::is_some) fallback=pages::login::Login>
                <Shell />
            </Show>
        </Show>
    }
}

#[component]
fn Shell() -> impl IntoView {
    let player = Player::new();
    provide_context(player);
    keys::install(player);
    view! {
        <Router>
            <Header />
            <main>
                <Routes fallback=|| view! { <p class="empty">"There is nothing here."</p> }>
                    <Route path=path!("/") view=pages::home::HomePage />
                    <Route path=path!("/library/:id") view=pages::library::LibraryPage />
                    <Route path=path!("/item/:id") view=pages::item::ItemPage />
                    <Route path=path!("/watch/:id") view=pages::watch::WatchPage />
                    <Route path=path!("/search") view=pages::search::SearchPage />
                    <Route path=path!("/settings") view=pages::settings::SettingsPage />
                </Routes>
            </main>
            <PlayerBar />
        </Router>
    }
}

#[component]
fn Header() -> impl IntoView {
    let path = use_location().pathname;
    let watching = move || path.with(|p| p.starts_with("/watch/"));
    view! {
        <header class:hidden=watching>
            <A href="/" attr:class="logo">
                "selah"
            </A>
            <nav>
                <A href="/search" attr:title="Search ( / )">
                    "Search"
                </A>
                <A href="/settings">"Settings"</A>
            </nav>
        </header>
    }
}
