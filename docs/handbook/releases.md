# Publish documentation releases

Use a release when two versions of a service need distinct guides. Use revisions to keep earlier edits to one page. By default Lekton keeps ten historical revisions per slug. Set `storage.revision_keep_last` to zero to retain all of them.

## Plan the first release

Enable `LKN__FEATURES__DOC_VERSIONING=true`. Use a disposable source to try the workflow first. Check out the full set of pages for that source. Finalizing its first release archives the previous unversioned set and makes the release the latest. Every subsequent sync for the source must name a release.

```bash
lekton-sync --version 1.0.0 --dry-run ./docs
lekton-sync --version 1.0.0 ./docs
```

The server verifies the manifest against the uploaded paths, content and metadata. A partial upload cannot be selected as a finished release. Retry the same command after fixing an import failure.

## Stage and promote

After changing the guide, publish a second version. Leave out `--latest` to inspect it before promotion.

```bash
lekton-sync --version 2.0.0 ./docs
```

Select it in the portal and check links, access and assets. Then move the alias with a token that covers every affected page.

```bash
lekton-sync --version 2.0.0 --latest ./docs
```

## Check both versions

An unpinned link, search and chat use the latest copy. For a source with ID `payments`, open `/docs/payment-retries?v=payments:1.0.0` to read the earlier copy. Repeat the `v` parameter to pin several sources. Compare the same sentence on both pages. If promotion stopped midway, retry the same release and check indexing before proceeding.
