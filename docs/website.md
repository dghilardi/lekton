# Public project website

The static English site in `website/` is published to GitHub Pages at
[the project URL](https://dghilardi.github.io/lekton/). It runs independently
of the portal. The former Italian entry point redirects to the English site.

## Build and preview

Use Node.js 22 or later. Run `npm ci`, then `npm run dev:website` and open
[the local preview](http://localhost:4173/lekton/). To change the port, use
`npm run dev:website -- --port 4174`. Restart after editing sources. The preview
rebuilds the site on startup and binds only to localhost.

`npm run build:website` writes `website/dist/`. To publish elsewhere, pass
`-- --site-url https://example.com/lekton/`. The base determines the canonical
links, JSON-LD, social image URLs and sitemap. Page and asset links are relative.

## Showcase

`layout.html` contains the common header and metadata. `index.html` is the
homepage body. The gallery and feedback example use native radio controls
and work without JavaScript. The five-step example is illustrative. The payment
schema in `demo/schemas/payment-service-api-v2.json` defines the idempotency
header and the 409 response. The example retention period is fictional.

`theme.mjs` extracts light and dark tokens and fonts from `style/tailwind.css`.
Both sites use the same `lekton-theme` storage key. `theme-init.js` runs before
paint. The CSS media query supplies a fallback without JavaScript.

The gallery uses unedited PNG screenshots under `website/screens/`. To refresh
them, load the repository demo with search enabled, sign in as the demo admin
and capture both themes in Chromium at 1100 × 710 CSS pixels (device scale 1).
The current captures come from the Linux x86_64 release of Lekton 0.48.0.
The deployment guide and search views also include the payment guides
and API example from the tutorials in the sidebar.

| File prefix | Page or action |
| --- | --- |
| `doc` | `/docs/deployment-guide` |
| `api` | `/schemas/payment-service-api` with the stable v2 selected |
| `prompt` | `/prompts` |
| `search` | Open search on the deployment guide and type `Docker` |

Use the suffixes `-light.png` and `-dark.png`. Refresh both themes together.
The book illustration is shipped as a
transparent WebP. Its source prompt is recorded alongside it.

## Handbook

The build renders the Markdown in [handbook](handbook/) and selected existing
operator guides. Register a new page in the ordered groups in
`website/handbook.mjs`. Its filename determines the URL. Start with one H1
and a short introductory paragraph. H2 sections populate the local outline
and search index. The settings page also includes the named sections from
`config/default.toml`, with environment variable names indexed for search. Use relative Markdown links so readers on GitHub can
follow them too. For a side-by-side file example, follow the instructions
with a fenced block whose info string includes a filename, such as
`markdown docs/payment-retries.md`.

HTML, navigation, section links and examples work without scripts. Search
fetches the static index on demand. No running portal or search service is
required. Browser tests cover both themes, keyboard search, clipboard
fallback and small screens. The build tests check internal links and anchors.

## Verification

Run `npm run test:website`, `npx playwright install chromium` and
`npm run test:website:e2e`. Use `WEBSITE_TEST_PORT=4174` if a preview is
already running to ensure you test a fresh build.

## Publishing with GitHub Pages

The [Project Website workflow](../.github/workflows/website.yml) runs the static
build tests and browser checks for website-related pull requests. On `main`, it
also uploads `website/dist/` and deploys that checked artifact through the
`github-pages` environment. Manual runs on feature branches validate without
publishing. Changes to the default application stylesheet rebuild the website
as well. All Actions are pinned to commit hashes.

For the initial publication, enable GitHub Pages for `dghilardi/lekton` and choose
**GitHub Actions** as its publishing source under **Settings → Pages**. Protect the
`github-pages` environment so only `main` can deploy. Then merge and push the
website branch to `main`, or run **Project Website** manually on `main` after the
source is configured. See GitHub's [custom workflow guide](https://docs.github.com/en/pages/getting-started-with-github-pages/using-custom-workflows-with-github-pages)
for the publishing-source and deployment settings.
