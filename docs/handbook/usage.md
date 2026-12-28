# Monitor usage and costs

Start with request volume and token consumption. Measure a representative day before setting limits. Decide what a credit means for your team and apply the same unit across models.

## Observe the workload

Enable `LKN__FEATURES__METRICS=true`. Protect `GET /metrics` at the proxy or set `LKN__SERVER__METRICS_TOKEN` and configure the scraper to send it as a bearer token. See the [metrics inventory](../operations.md#prometheus-metrics).

Use `lekton_llm_credits_millis_total` to track spend in thousandths of a credit. Investigate `lekton_llm_unpriced_calls_total` before trusting totals. Configure token rates under `usage.pricing` using the exact model name. A reranker uses `per_call`.

## Inspect individual use

Set `LKN__USAGE__EVENT_LOG=true` to retain per-call records for the admin usage report. Events expire after 90 days. Check the report’s [identity rules](../operations.md#ai-usage-report-identities) before attributing older activity to a person.

## Set a spending limit

A nonzero `usage.daily_credit_cap` sets an instance-wide UTC daily ceiling. Background transcription pauses at 80% of that limit. `usage.max_concurrent_per_caller` limits simultaneous generation requests.

For an individual allowance, enable `usage.budget.enabled` and choose a burst capacity and hourly refill rate under `usage.budget.default`. Assign named plans for exceptions. A spending plan grants no additional reading rights. Test a low limit in staging before enabling it in production.
