# Share versioned prompts

Publish a reusable review prompt from Git. Keep the same slug as you refine the instructions so readers can find the updated template.

## Add a definition

Create `docs/prompts/code-review.yaml` for a `./docs` sync. Override the directory with `prompts_dir` in `.lekton.yml`.

```yaml docs/prompts/code-review.yaml
name: Code Review
description: Review a patch before merge
owner: platform-team
access_level: developer
status: active
publish_to_mcp: true
default_primary: true
context_cost: medium
tags: [engineering, review]
variables:
  - name: diff
    description: Unified diff to inspect
    required: true
prompt_body: |
  Review the following diff:
  {{diff}}
```

## Publish and verify

Enable `features.prompt_library`. Run `lekton-sync --dry-run ./docs` and check the new slug. Publish with `lekton-sync ./docs`. Open the prompt library as a developer and supply a small diff. Change the body, publish again and inspect its version history. Avoid including real secrets in examples or variables.

With MCP enabled, call `get_prompt` with `{"prompt_slug":"prompts/code-review"}`. Access still depends on the token and reader. If a prompt is missing from discovery, check its status, access level and `publish_to_mcp` before changing permissions.

## Prompt fields

| Field | Required | Description |
|---|---|---|
| `name` | No | Human-readable prompt name. Defaults to the file slug segment. |
| `description` | Yes | Short description shown in Lekton. |
| `owner` | Yes* | Owning team or service. Falls back to `default_service_owner` if configured. |
| `access_level` | No | Falls back to `default_access_level`, then `public`. |
| `status` | No | Prompt lifecycle status. Defaults to `active`. |
| `tags` | No | Optional tags array. |
| `variables` | No | Optional variable descriptors (`name`, `description`, `required`). |
| `publish_to_mcp` | No | Publish this prompt to MCP discovery/context. Defaults to `false`. |
| `default_primary` | No | Include in the default MCP context unless hidden by the user. Defaults to `false`. |
| `context_cost` | No | Prompt context weight hint. Defaults to `medium`. |
| `slug` | No | Overrides the slug derived from the prompt file path. |
| `lekton-import` | No | Set to `false` to skip the prompt. |
| `prompt_body` | Yes | Raw prompt body uploaded to Lekton. |

The prompt slug is derived from the path relative to the prompt directory and prefixed with `prompts/` by default (for example `prompts/code-review.yaml` → `prompts/code-review`).
