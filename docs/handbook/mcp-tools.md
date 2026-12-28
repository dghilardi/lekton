# MCP tools and resources

Initialize a [Streamable HTTP connection](mcp.md) and inspect `tools/list` for the tools available to this client. Features, permissions and token limits affect discovery and results. The examples below are tool arguments.

## Documents

Use `resources/list` to discover readable pages and `resources/read` with a URI such as `lekton://docs/payment-retries` for the full Markdown. The URI template is `lekton://docs/{id}`.

| Tool | Purpose |
| --- | --- |
| `get_index` | Legacy navigation tree with slugs and resource URIs |
| `search_documents` | Search passages by `query`. Use `mode: "lexical"` for exact words. Narrow by `tags`, `source_id` or `slug_prefix`. |
| `read_document` | Read the entire page by `slug` or resource URI |
| `get_document_outline` | Find section anchors without loading the full page |
| `read_document_section` | Pass the same `slug` and a returned `section_anchor` |

When a passage comes from an attachment, inspect `attachment_key` and `referenced_by` to identify a visible page that links it.

## API contracts

Use `list_schemas` to browse and `search_schemas` for metadata. Pass `{"name":"payment-service-api"}` to `get_schema_detail` to inspect visible versions. Use `get_schema_content` with that name and `"version":"2.0.0"` for the actual specification.

Call `search_schema_operations` to find the endpoint before reading the whole file.

```json
{"query":"charges","schema_name":"payment-service-api","limit":5}
```

Compare the result with `POST /charges` in the registry. Search results identify operations. Check the versioned artifact before making a claim about a request or response.

## Prompts

Use `list_prompts` or `search_prompts` to discover templates. Pass `prompt_slug` to `get_prompt`. Use `get_context_prompts` for the selected context. Native clients can also use `prompts/list` and `prompts/get` for published prompts. See the [prompt format](prompts.md).

## Feedback and sources

| Task | Tools |
| --- | --- |
| Find earlier work | `search_documentation_feedback`, `list_documentation_feedback` |
| Report a gap or suggest a correction | `report_missing_documentation`, `propose_documentation_improvement` |
| Identify a repository and owner | `list_sources` |
| Start work | `claim_documentation_feedback`, `create_documentation_delivery` |
| Link a Git review | `attach_delivery_pull_request`, `submit_documentation_feedback_for_review` |
| Recover abandoned work | `cancel_documentation_delivery`, `reopen_stale_documentation_claims` |

Use the input schema returned for each tool. Preserve the feedback ID, delivery ID and exact trailer between calls. Follow [a reviewed fix](feedback.md) through publication before telling the reporter it is resolved.
