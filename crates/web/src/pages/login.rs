use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::widgets::ErrorNote;
use crate::{Session, api, native};

#[component]
pub fn Login() -> impl IntoView {
    let session = expect_context::<Session>();
    let server = RwSignal::new(api::last_server().unwrap_or_default());
    // Where the typing starts: the app asks for a server the first time.
    let without_server = native::available() && server.with_untracked(String::is_empty);
    let username = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let submit = move |event: SubmitEvent| {
        event.prevent_default();
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let result =
                api::login(&server.get_untracked(), username.get_untracked(), password.get_untracked()).await;
            busy.set(false);
            match result {
                Ok(user) => session.0.set(Some(user)),
                Err(message) => error.set(Some(message)),
            }
        });
    };
    view! {
        <main class="login">
            <h1>"selah"</h1>
            <form on:submit=submit>
                {native::available()
                    .then(|| {
                        view! {
                            <label>
                                "Server"
                                <input type="url" placeholder="https://selah.example.org" bind:value=server autofocus=without_server required />
                            </label>
                        }
                    })}
                <label>"Name" <input autocomplete="username" autocapitalize="none" autofocus=!without_server bind:value=username required /></label>
                <label>
                    "Password"
                    <input type="password" autocomplete="current-password" bind:value=password required />
                </label>
                {move || error.get().map(|message| view! { <ErrorNote message /> })}
                <button class="main" disabled=move || busy.get()>"Sign in"</button>
            </form>
        </main>
    }
}
