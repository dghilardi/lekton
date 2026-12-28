# Publish after a merge

Run `lekton-sync` on the reviewed commit so the portal follows your default branch. Use the same scan root, source ID and CLI version as your successful local run.

## Prepare the runner

Install the [matching CLI release](https://github.com/dghilardi/lekton/releases) on a runner that can reach your portal. Provide `LEKTON_URL` as a repository variable and `LEKTON_TOKEN` as a protected secret. Give the service token only the scopes required by this repository.

The example assumes a trusted self-hosted GitHub Actions runner with Git and `lekton-sync` on its path. Put it in `.github/workflows/publish-guides.yml`. Change `main` if your default branch has a different name.

```yaml
name: Publish guides
on:
  push:
    branches: [main]
permissions:
  contents: read
concurrency: publish-guides
jobs:
  publish:
    runs-on: self-hosted
    steps:
      - uses: actions/checkout@v7
        with:
          fetch-depth: 0
          persist-credentials: false
      - run: lekton-sync ./docs
        env:
          LEKTON_URL: ${{ vars.LEKTON_URL }}
          LEKTON_TOKEN: ${{ secrets.LEKTON_TOKEN }}
```

## Check the first run

Before enabling the write step, use `lekton-sync --dry-run ./docs` on the trusted runner. Check the source, upload count and proposed archives. Leave archiving disabled until you know the checkout includes every page in that source. Review [archive counts](cli.md#interpret-archive-counts) for shared prompts and schemas. Never pass the publishing token to untrusted pull request code.

Merge a one-line change. Verify the job succeeded, open the same document URL, and compare the rendered sentence with the commit. If the job timed out, retry the same commit with `--verbose` and inspect the [import job](../operations.md#durable-document-imports).

## Keep feedback connected

For a documentation fix, keep the exact `Lekton-Delivery:` trailer on the merged commit. Full history lets the CLI look back to the last sync even after several commits. A squash merge that drops the trailer can publish the text while leaving the feedback in review.
