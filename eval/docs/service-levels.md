+++
access_level = "internal"
source_id = "aurora-operations"
tags = ["slo", "reliability"]
+++
# Service Level Objectives

| Service | Objective | Window |
|---------|-----------|--------|
| Shipments API availability | 99.95% | 30 days |
| Shipments API latency, 95th percentile | 300 ms | 30 days |
| Tracking event freshness | 99% within 60 seconds | 7 days |
| Label printing | 99.9% of the jobs within 5 seconds | 30 days |

## Error budget

An availability of 99.95% allows about 21 minutes of downtime in 30 days. When half of the budget is gone, the team reviews the releases of the next week. When it is all gone, only fixes are released until the window recovers.

## What does not count

Planned maintenance announced seven days before, and errors caused by an invalid request of the client.
