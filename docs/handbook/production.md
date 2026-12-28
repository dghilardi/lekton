# Deploy Lekton

Run the portal behind HTTPS with your own identity provider, MongoDB and an S3-compatible bucket. Start with one private guide and two test accounts before importing the rest of your repositories.

## Choose a release

Download the server archive and matching CLI from [GitHub Releases](https://github.com/dghilardi/lekton/releases). Verify the files against `SHA256SUMS` in the download directory.

```bash
sha256sum -c SHA256SUMS --ignore-missing
```

Keep the extracted `site/` directory with its server binary, including `site/hash.txt`. Run from the extracted directory after configuring the environment.

For a Debian package, install the downloaded file with `sudo apt install ./lekton_<version>_amd64.deb`, substituting its real name. Edit `/etc/lekton/lekton.env` before running `sudo systemctl enable --now lekton`. Check startup with `journalctl -u lekton`.

## Replace the demo infrastructure

1. Provision an authenticated MongoDB database for metadata, access rules and users. Configure `LKN__DATABASE__URI` and `LKN__DATABASE__NAME`.
2. Create a private bucket for content and assets. Set `LKN__STORAGE__BUCKET`, `AWS_REGION` and, for Garage or MinIO, `LKN__STORAGE__ENDPOINT`. Give the server credentials through the AWS credential chain.
3. Set `LKN__AUTH__DEMO_MODE=false`. Supply a private `LKN__AUTH__JWT_SECRET` and [provider settings](authentication.md) in the release's `lekton.env.example`. Register your HTTPS callback ending in `/auth/callback`. Keep secrets in a secret store or restricted environment file.
4. Configure [trusted proxies and streaming](../operations.md#reverse-proxy-and-rate-limiting). Keep the database and storage off the public network. Protect metrics separately if you enable them.

For the archive, with the environment already loaded and a reverse proxy on the same host, start the server.

```bash
LEPTOS_SITE_ROOT=site LEPTOS_SITE_ADDR=127.0.0.1:3000 ./lekton
```

## Verify the deployment

Check `GET /health/ready`. Open the public URL and check that authentication returns to the expected host. Verify styles and navigation load. Create a scoped [service token](../operations.md#token-scopes) and publish one restricted guide. Confirm an authorized reader can open it and a second account without access cannot.

Enable optional [search](search.md) or [chat](chat.md) only after the base portal works. For remote MCP clients, include your public hostname in `mcp.allowed_hosts`.

## Prepare for an upgrade

Back up [MongoDB](../operations.md#mongodb) and [object storage](../operations.md#s3-garage-minio) together. Test restoring both into a separate environment. Record the current version and configuration, review release notes and check the upgrade steps for your search and vector stores. Deploy the new server and its matching assets together. Verify the same guide, access check and sync after the upgrade.
