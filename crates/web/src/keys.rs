//! The keyboard, everywhere but in a text field:
//!
//! | Key | |
//! |---|---|
//! | `/` | search |
//! | arrows | move between cards and rows |
//! | space | pause or go on (music; the video page has its own keys) |
//! | `[` `]` | previous, next track |

use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement, KeyboardEvent};

use crate::player::Player;

fn document() -> Option<web_sys::Document> {
    web_sys::window()?.document()
}

/// Whether the key press belongs to a control rather than to the page.
pub fn is_typing(event: &KeyboardEvent) -> bool {
    let Some(target) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) else { return false };
    matches!(target.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT")
}

pub fn install(player: Player) {
    let handle = window_event_listener(ev::keydown, move |event| {
        if is_typing(&event) || event.ctrl_key() || event.alt_key() || event.meta_key() {
            return;
        }
        let watching = window().location().pathname().is_ok_and(|p| p.starts_with("/watch/"));
        let focused = document().and_then(|d| d.active_element());
        let on_button = focused.as_ref().is_some_and(|e| e.tag_name() == "BUTTON");
        match event.key().as_str() {
            "/" => {
                // The link in the header, so that the router handles it.
                if let Some(link) = query("header nav a[href='/search']") {
                    link.click();
                }
            }
            " " if !watching && !on_button => player.toggle(),
            "[" if !watching => player.previous(),
            "]" if !watching => player.next(),
            key @ ("ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown") if !watching => {
                if !move_focus(focused, key) {
                    return;
                }
            }
            _ => return,
        }
        event.prevent_default();
    });
    on_cleanup(move || handle.remove());
}

fn query(selector: &str) -> Option<HtmlElement> {
    document()?.query_selector(selector).ok()??.dyn_into().ok()
}

/// Focus the nearest card or row in a direction.
fn move_focus(from: Option<Element>, key: &str) -> bool {
    let Some(nodes) = document().and_then(|d| d.query_selector_all("main .card, main .row").ok()) else {
        return false;
    };
    let all: Vec<HtmlElement> =
        (0..nodes.length()).filter_map(|i| nodes.item(i)?.dyn_into::<HtmlElement>().ok()).collect();
    let current = from.filter(|f| all.iter().any(|e| e.is_same_node(Some(f))));
    let Some(current) = current else {
        // Nothing is focused yet.
        return all.first().is_some_and(|e| e.focus().is_ok());
    };
    let middle = |e: &Element| {
        let r = e.get_bounding_client_rect();
        (r.left() + r.width() / 2.0, r.top() + r.height() / 2.0)
    };
    let (x, y) = middle(&current);
    let nearest = all
        .iter()
        .filter_map(|e| {
            let (ex, ey) = middle(e);
            let (dx, dy) = (ex - x, ey - y);
            let (along, across) = match key {
                "ArrowLeft" => (-dx, dy),
                "ArrowRight" => (dx, dy),
                "ArrowUp" => (-dy, dx),
                _ => (dy, dx),
            };
            // Staying in line matters more than being near.
            (along > 1.0).then(|| (along + across.abs() * 3.0, e))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    nearest.is_some_and(|(_, e)| e.focus().is_ok())
}
