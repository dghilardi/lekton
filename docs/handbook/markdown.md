# Write a Markdown guide

Add a Markdown file below the scan root. Opt in explicitly so private notes and planning files in the same repository stay out of the portal.

## Front matter

Place the YAML block at the very start of the file. Set a stable slug for any page you plan to link to.

```markdown
---
lekton-import: true
title: My Document
summary: Short summary used in MCP resource discovery
slug: guides/onboarding
access_level: public               # defaults to "public"
service_owner: my-team             # optional
tags: [guide, onboarding]          # optional
order: 10                          # optional, for ordering within a section
is_hidden: false                   # optional
---

Document body...
```

## Document fields

| Field | Required | Description |
|---|---|---|
| `lekton-import` | Yes | Set to `true`. Files without this flag are skipped. |
| `title` | No | Human-readable title. Defaults to a humanized slug segment. Shown above the text when the body has no H1. |
| `summary` | No | Short summary used for MCP resource discovery. Recommended length: 50-200 characters. |
| `slug` | No | Explicit document slug. Defaults to title-derived slug, then path-derived slug. |
| `access_level` | No | Falls back to `default_access_level`, then `public`. |
| `service_owner` | No | Falls back to `default_service_owner`, then empty. |
| `tags` | No | Optional tags array. |
| `parent_slug` | No | Optional explicit parent slug. Defaults to the parent path segment. |
| `order` | No | Optional order within a section. Defaults to implicit filename order. |
| `is_hidden` | No | Hide from navigation while keeping direct access. Defaults to `false`. |

## Keep the URL stable

An explicit `slug` wins. Otherwise `README.md` and `index.md` represent their directory. For other files, a title supplies the final slug segment when present. Without a title, the CLI uses the path. A configured `slug_prefix` applies to all of them.

For example, scanning `./docs` with prefix `platform` maps `docs/index.md` to `platform`. The file `docs/setup.md` with title “Local setup” becomes `platform/local-setup`. Give it `slug: setup` to keep `/docs/platform/setup` through title changes.

## Organize the sidebar

By default the parent comes from the slug path. Set `parent_slug` to override it, relative to the configured prefix. Use `order` for sibling order. A hidden page stays reachable by URL. Use an access level to restrict reading.

## Link a guide or file

Keep paths relative to the Markdown file. For example, put `setup.md` next to `index.md` and the diagram in a child folder.

```markdown
[Set up the service](./setup.md)
![Deployment topology](./images/topology.png)
```

Publish both pages with the same source ID so the server can resolve the document link. The CLI discovers local assets and checks their hashes. Check file size, case and path if a file is missing. Test the final link as a reader, especially when several pages reference one asset.
