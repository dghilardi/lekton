//! The parent of a page, chosen by typing. Shared by the editor and the
//! document upload form.
use leptos::prelude::*;

use super::{described_by, FieldError};
use crate::app::NavItem;

const HINT_ID: &str = "parent-hint";
const ERROR_ID: &str = "parent-error";

/// A text field that suggests the pages and sections of the navigation. Its
/// value is a slug, empty for the top level; check it with [`parent_error`].
#[component]
pub fn ParentPicker(
    id: &'static str,
    /// `None` until the navigation is loaded.
    nav: Signal<Option<Vec<NavItem>>>,
    value: ReadSignal<String>,
    on_input: Callback<String>,
    #[prop(into)] error: Signal<Option<String>>,
) -> impl IntoView {
    view! {
        <input
            id=id
            list="parent-options"
            autocomplete="off"
            placeholder="Top level"
            class="input input-bordered w-full"
            aria-invalid=move || error.with(Option::is_some).then_some("true")
            aria-describedby=move || described_by(Some(HINT_ID), ERROR_ID, error.with(Option::is_some))
            prop:value=value
            on:input=move |ev| on_input.run(event_target_value(&ev))
        />
        <Suspense>
            <datalist id="parent-options">
                {move || {
                    let mut pages = Vec::new();
                    flatten(&nav.get().unwrap_or_default(), &mut pages);
                    pages
                        .into_iter()
                        .map(|(slug, title)| view! { <option value=slug>{title}</option> })
                        .collect_view()
                }}
            </datalist>
        </Suspense>
        <p id=HINT_ID class="text-sm text-base-content/65 mt-1">
            "Type part of a title or path and pick a page. Leave empty for the top level."
        </p>
        <FieldError id=ERROR_ID error=error />
    }
}

/// The message for a parent that is not in the navigation. The parent the page
/// already has is accepted: it may be a draft or a page this reader cannot see.
pub fn parent_error(nav: Option<&[NavItem]>, value: &str, current: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value == current {
        return None;
    }
    let mut pages = Vec::new();
    flatten(nav?, &mut pages);
    (!pages.iter().any(|(slug, _)| slug == value))
        .then(|| "No page or section has this path. Pick one from the list.".into())
}

/// `(slug, title)` of every item of the tree, parents first.
fn flatten(items: &[NavItem], out: &mut Vec<(String, String)>) {
    for item in items {
        out.push((item.slug.clone(), item.title.clone()));
        flatten(&item.children, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(slug: &str, children: Vec<NavItem>) -> NavItem {
        NavItem {
            slug: slug.into(),
            title: slug.into(),
            parent_slug: None,
            order: 0,
            has_page: true,
            children,
        }
    }

    #[test]
    fn only_a_changed_parent_must_be_in_the_navigation() {
        let nav = [item("guides", vec![item("guides/start", vec![])])];
        let error = |value, current| parent_error(Some(&nav), value, current);
        assert_eq!(error("", "guides"), None);
        assert_eq!(error(" guides/start ", ""), None);
        assert_eq!(error("hidden", "hidden"), None);
        assert!(error("Getting started", "").is_some());
        assert!(error("guides/", "guides").is_some());
        assert_eq!(parent_error(None, "anything", ""), None);
    }
}
