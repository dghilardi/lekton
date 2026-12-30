mod browser_action;
mod contextual_sidebars;
mod custom_css;
mod diagnostics;
mod document_attribution;
mod field_error;
mod layout;
mod logo;
mod markdown_content;
mod modal_dialog;
mod navigation;
mod parent_picker;
mod reader_resource;
mod release_pin_strip;
mod release_selector;
mod search;
mod state_panel;
mod theme;
mod user_menu;

pub use browser_action::*;
pub use contextual_sidebars::*;
pub use custom_css::*;
pub use document_attribution::*;
pub use field_error::*;
pub use layout::*;
pub use logo::*;
pub use markdown_content::*;
pub use modal_dialog::*;
pub use navigation::*;
pub use parent_picker::*;
pub use reader_resource::*;
pub use release_pin_strip::*;
pub use release_selector::*;
pub use search::*;
pub use state_panel::*;
pub use theme::*;
pub use user_menu::*;

/// Copy text to the clipboard. The text is passed as an argument, never
/// spliced into script source.
#[cfg(feature = "hydrate")]
pub fn copy_to_clipboard(text: &str) {
    use wasm_bindgen::{JsCast, JsValue};
    let write = || -> Option<()> {
        let navigator = js_sys::Reflect::get(&js_sys::global(), &"navigator".into()).ok()?;
        let clipboard = js_sys::Reflect::get(&navigator, &"clipboard".into()).ok()?;
        let write_text = js_sys::Reflect::get(&clipboard, &"writeText".into())
            .ok()?
            .dyn_into::<js_sys::Function>()
            .ok()?;
        write_text
            .call1(&clipboard, &JsValue::from_str(text))
            .ok()?;
        Some(())
    };
    let _ = write();
}

/// The URL's release pins, shared by every link renderer.
///
/// Rule for SSR: a `Memo` read by more than one `Suspense` boundary must be
/// computed before the first boundary renders (as `Layout` does for this one),
/// because boundaries resolve concurrently on server worker threads and a
/// first computation racing another thread can expose an unset value.
#[derive(Clone, Copy)]
pub struct ActiveReleasePins(pub leptos::prelude::Memo<Vec<String>>);

/// The title of the home page, and of any page until it names itself.
pub const PORTAL_TITLE: &str = "Lekton — Internal Developer Portal";

/// A document `<title>`: the page's own name first, then its section, then the
/// product, e.g. `Getting Started · Docs · Lekton`. Empty parts are skipped.
pub fn page_title(parts: &[&str]) -> String {
    parts
        .iter()
        .copied()
        .filter(|part| !part.trim().is_empty())
        .chain(["Lekton"])
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Add the active URL release pins to an internal documentation link.
pub fn active_release_pin_values() -> Vec<String> {
    use leptos::prelude::*;

    use_context::<ActiveReleasePins>()
        .map(|active| active.0.get())
        .unwrap_or_default()
}

/// Add the active URL release pins to an internal documentation link.
pub fn pinned_doc_href(url: &str) -> String {
    crate::versioning::with_release_pins(url, &active_release_pin_values())
}

#[cfg(test)]
mod page_title_tests {
    use super::page_title;

    #[test]
    fn titles_read_from_page_to_product() {
        assert_eq!(
            page_title(&["Getting Started", "Docs"]),
            "Getting Started · Docs · Lekton"
        );
        assert_eq!(page_title(&["Chat"]), "Chat · Lekton");
        assert_eq!(page_title(&["", "Docs"]), "Docs · Lekton");
    }
}
