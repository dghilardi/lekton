# Run the local demo

Explore a populated portal with a payment API, engineering guides and reusable prompts. You only need Git and Docker with the Compose plugin.

## Start the portal

Use a machine on an isolated network. The example publishes ports for the portal and its backing services and uses known credentials.

```bash
git clone https://github.com/dghilardi/lekton.git
cd lekton
docker compose up --build lekton demo-loader
```

The first build compiles Rust and the browser application. Compose starts MongoDB, Garage, Meilisearch and Qdrant. The loader runs once after Lekton becomes healthy. Check its output for successful imports. The portal can serve guides without a model provider.

## Compare two readers

Open [localhost:3000](http://localhost:3000). These accounts are exclusive to demo mode. Each password matches the username.

| Sign in as | Try this |
| --- | --- |
| `admin` | Open the schema registry. Select **Payment Service API** and inspect `POST /charges` in v2. |
| `demo` | Explore the guides as a regular signed-in reader. |
| `public` | Use a private window to see the portal with public access only. |

Follow [Publish your first guide from Git](publish-from-git.md) to add a missing policy. Leave Compose running while you work.

## Recover a missing example

If the portal opens with no guides, check the services and the loader from a second terminal in the checkout.

```bash
docker compose ps -a
docker compose logs lekton demo-loader
```

After the server becomes healthy, rerun `docker compose run --rm demo-loader` to reload sample content. Avoid editing those samples in place if you plan to reload them.

## Stop the demo

Press Ctrl+C in the first terminal, then run `docker compose down`. Your named volumes survive. Keep demo accounts, tokens and storage separate from [production](production.md).
