# Register an API contract

Publish a versioned specification beside its guide. Enable `features.schema_registry` and use a service token that can write the schema name.

## Put the contract under the scan root

For the [first guide](publish-from-git.md), create `docs/schemas/payments/`. Copy the demo files `payment-service-api-v1.json` and `payment-service-api-v2.json` from the Lekton checkout’s `demo/schemas/` folder into it.

Save this manifest next to the files. A version can override the default audience, so check both versions before publishing.

```yaml lekton.schema.yml
name: payments-example
schema_type: openapi
service_owner: payments
default_access_level: developer
tags: [payments, api]
versions:
  - file: payment-service-api-v1.json
    version: 1.0.0
    status: deprecated
    access_level: public
  - file: payment-service-api-v2.json
    version: 2.0.0
    status: stable
```

## Preview and publish

```bash
lekton-sync --dry-run ./docs
lekton-sync ./docs
```

Look for `payments-example` in the registry. Switch between the deprecated v1 and stable v2. An authorized developer should see both. A public reader should only see v1. Use `beta` to distinguish a preview from a supported release. Status describes maturity. Access levels govern visibility.

## Choose a format

Use `openapi` for HTTP operations, `asyncapi` for channels and event messages, or `jsonschema` for data validation. Keep one format per manifest. Give a second contract its own directory, name and version list.

## Manifest fields

| Field | Required | Description |
|---|---|---|
| `name` | No | Schema name. Defaults to the manifest directory relative to `schemas_dir`. |
| `schema_type` | Yes | One of `openapi`, `asyncapi`, `jsonschema`. |
| `service_owner` | Yes* | Owning team/service. Falls back to `default_service_owner`. |
| `default_access_level` | No | Default applied to versions without `access_level`. |
| `tags` | No | Schema-level tags stored in Lekton metadata. |
| `versions[].file` | Yes | Relative path to the spec file from the manifest directory. |
| `versions[].version` | Yes | Semantic or release version string shown in the registry. |
| `versions[].status` | No | Version lifecycle: `stable`, `beta`, `deprecated`. Defaults to `stable`. |
| `versions[].access_level` | No | Per-version access level. Falls back to `default_access_level`, then project defaults, then `public`. |

The CLI computes separate content and metadata hashes for each schema version, calls `POST /api/v1/schemas/sync`, and uploads only new or changed versions.

## Find an operation

In the demo, open **Payment Service API**, select `2.0.0` and find `POST /charges`. Check the header and the 409 response. To find the same operation through MCP, use [search_schema_operations](mcp-tools.md#api-contracts). If an older import has no operations, ask a Platform Operator to reindex schema endpoints and check the status before retrying.
