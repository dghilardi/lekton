use leptos::prelude::*;

use crate::app::{get_navigation, NavItem};

/// Slug of the documentation page at a URL path; empty outside `/docs`.
fn page_slug(pathname: &str) -> &str {
    pathname.strip_prefix("/docs/").unwrap_or_default()
}

/// Whether `slug` is this entry or one beneath it.
fn holds(item: &NavItem, slug: &str) -> bool {
    item.slug == slug || item.children.iter().any(|child| holds(child, slug))
}

/// The entries from the top of the tree down to a page's own. For a page the
/// tree leaves out, such as a hidden one, down to its closest listed folder.
pub(crate) fn nav_path<'a>(items: &'a [NavItem], mut slug: &str) -> Vec<&'a NavItem> {
    while !items.iter().any(|item| holds(item, slug)) {
        let Some((folder, _)) = slug.rsplit_once('/') else {
            return vec![];
        };
        slug = folder;
    }
    let next = |items: &'a [NavItem]| items.iter().find(|item| holds(item, slug));
    std::iter::successors(next(items), |item| next(&item.children)).collect()
}

/// Index of the top-level section whose pages the sidebar lists: the one that
/// holds the page in the tree, whatever its URL says. `None` for a page with no
/// section around it, or unknown.
fn section_of(items: &[NavItem], slug: &str) -> Option<usize> {
    let section = *nav_path(items, slug).first()?;
    items
        .iter()
        .position(|item| !item.children.is_empty() && item.slug == section.slug)
}

/// Opens the groups around the current page's entry and brings it into view,
/// scrolling the sidebar only.
#[cfg(feature = "hydrate")]
fn reveal_current_page() {
    let Some(sidebar) = document().get_element_by_id("portal-navigation") else {
        return;
    };
    let Ok(Some(entry)) = sidebar.query_selector(".lekton-sidebar-link[aria-current]") else {
        return;
    };
    while let Ok(Some(group)) = entry.closest("details:not([open])") {
        let _ = group.set_attribute("open", "");
    }
    keep_in_view(&sidebar, &entry);
}

/// Scrolls `list`, and nothing around it, when `entry` is out of its view.
#[cfg(feature = "hydrate")]
pub(crate) fn keep_in_view(list: &web_sys::Element, entry: &web_sys::Element) {
    let (frame, row) = (
        list.get_bounding_client_rect(),
        entry.get_bounding_client_rect(),
    );
    if row.top() < frame.top() || row.bottom() > frame.bottom() {
        let offset = row.top() - frame.top() - frame.height() / 2.0;
        list.set_scroll_top(list.scroll_top() + offset as i32);
    }
}

// The entries take `pathname` from the tree: they render when the navigation
// resolves, and by then an aborted response may have torn the router down.
#[component]
fn PageLink(slug: String, title: String, pathname: Memo<String>) -> impl IntoView {
    let path = format!("/docs/{slug}");
    let href = path.clone();
    let is_current = move || pathname.try_get().is_some_and(|current| current == path);
    view! {
        <li>
            <a
                href=move || crate::components::pinned_doc_href(&href)
                aria-current=move || is_current().then_some("page")
                class="lekton-sidebar-link transition-colors text-sm py-1.5"
            >
                {title}
            </a>
        </li>
    }
}

/// Recursive navigation item component for rendering tree structure.
#[component]
fn NavigationItem(
    item: NavItem,
    pathname: Memo<String>,
    #[prop(optional)] level: u32,
) -> impl IntoView {
    if item.children.is_empty() {
        return view! { <PageLink slug=item.slug title=item.title pathname /> }.into_any();
    }
    // Only the current page's branch starts open. After that the groups are
    // the reader's to open and close.
    let open = holds(
        &item,
        page_slug(&pathname.try_get_untracked().unwrap_or_default()),
    );
    let pages = view! {
        // Under its own title: groups often hold another page called "Overview".
        {item.has_page.then(|| view! {
            <PageLink slug=item.slug title=item.title.clone() pathname />
        })}
        {item.children.into_iter().map(|child| view! {
            <NavigationItem item=child pathname level=level + 1 />
        }).collect::<Vec<_>>()}
    };
    if level >= 3 {
        view! {
            <li class="menu-title mt-2 mb-1">{item.title}</li>
            {pages}
        }
        .into_any()
    } else {
        view! {
            <li>
                <details open=open>
                    <summary class="transition-colors font-medium text-sm">{item.title}</summary>
                    <ul class="before:w-[1px] before:bg-base-300 ml-2 border-l border-base-200/50 mt-1">
                        {pages}
                    </ul>
                </details>
            </li>
        }
        .into_any()
    }
}

/// Reader navigation for the URL's release pins, shared through context by
/// the layout so the navbar, the sidebar and the home page fetch it once per
/// page instead of once each.
#[derive(Clone, Copy)]
pub struct SharedNavigation(pub Resource<Result<Vec<NavItem>, ServerFnError>>);

/// A navigation resource that follows the URL's release pins: the tree
/// re-resolves whenever they change.
pub fn navigation_resource() -> Resource<Result<Vec<NavItem>, ServerFnError>> {
    let query = leptos_router::hooks::use_query_map();
    crate::components::reader_resource(
        move || {
            query
                .read()
                .get_all(crate::versioning::PIN_PARAM)
                .unwrap_or_default()
        },
        |pins| get_navigation(Some(pins)),
    )
}

/// The layout's shared navigation, or a resource of its own when rendered
/// outside the layout.
pub fn use_navigation() -> Resource<Result<Vec<NavItem>, ServerFnError>> {
    use_context::<SharedNavigation>()
        .map(|shared| shared.0)
        .unwrap_or_else(navigation_resource)
}

/// Navigation tree component that renders the sidebar navigation.
#[component]
pub fn NavigationTree() -> impl IntoView {
    let nav_resource = use_navigation();
    let pathname = leptos_router::hooks::use_location().pathname;

    view! {
        <Suspense fallback=move || view! {
            <li><span class="loading loading-spinner loading-sm"></span></li>
        }>
            {move || {
                nav_resource.try_get().flatten().map(|result| match result {
                    Ok(items) => {
                        let items = StoredValue::new(items);
                        // Built again only when the section changes, so the
                        // groups stay as the reader left them between pages.
                        let section = Memo::new(move |_| {
                            let current = pathname.try_get().unwrap_or_default();
                            items.with_value(|items| section_of(items, page_slug(&current)))
                        });
                        #[cfg(feature = "hydrate")]
                        Effect::new(move |_| {
                            pathname.track();
                            request_animation_frame(reveal_current_page);
                        });
                        // Root-level sections live in the navbar only: the
                        // sidebar shows the *children* of the current one, or
                        // every top-level item on a page outside of them all.
                        (move || {
                            let entries = items.with_value(|items| match section.get() {
                                Some(index) => items[index].children.clone(),
                                None => items.clone(),
                            });
                            entries.into_iter().map(|item| view! {
                                <NavigationItem item pathname />
                            }).collect::<Vec<_>>()
                        }).into_any()
                    }
                    Err(e) if crate::auth::refresh_client::is_auth_error(&e) => {
                        let login_href = crate::components::use_login_href();
                        view! {
                            <li><a href=move || login_href.get() class="text-sm">"Log in to restore navigation"</a></li>
                        }.into_any()
                    }
                    Err(e) => {
                        view! {
                            <li class="text-error">{format!("Error loading navigation: {}", e)}</li>
                        }.into_any()
                    }
                })
            }}
        </Suspense>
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

    fn tree() -> Vec<NavItem> {
        vec![
            item(
                "guides",
                vec![item(
                    "guides/setup",
                    vec![item("guides/setup/linux", vec![])],
                )],
            ),
            item("specs", vec![item("guides/setup/protocol", vec![])]),
            item("faq", vec![]),
        ]
    }

    #[test]
    fn the_sidebar_section_comes_from_the_tree_not_from_the_url() {
        let items = tree();
        assert_eq!(section_of(&items, "guides"), Some(0));
        assert_eq!(section_of(&items, "guides/setup/linux"), Some(0));
        // Filed under Specs, with the address of a guide.
        assert_eq!(section_of(&items, "guides/setup/protocol"), Some(1));
        // Missing from the tree: the closest folder that is there.
        assert_eq!(section_of(&items, "guides/setup/hidden/page"), Some(0));
        assert_eq!(section_of(&items, "faq"), None);
        assert_eq!(section_of(&items, "nowhere/page"), None);
        assert_eq!(section_of(&items, ""), None);
    }

    #[test]
    fn a_page_path_follows_the_tree_not_the_url() {
        let items = tree();
        let path = |slug| -> Vec<_> {
            nav_path(&items, slug)
                .iter()
                .map(|entry| entry.slug.as_str())
                .collect()
        };
        assert_eq!(
            path("guides/setup/linux"),
            ["guides", "guides/setup", "guides/setup/linux"]
        );
        assert_eq!(
            path("guides/setup/protocol"),
            ["specs", "guides/setup/protocol"]
        );
        assert_eq!(path("guides/setup/hidden/page"), ["guides", "guides/setup"]);
        assert!(path("nowhere/page").is_empty());
    }
}
