+++
access_level = "internal"
source_id = "aurora-operations"
tags = ["runbook", "kafka", "on-call"]
+++
# Event Pipeline Runbook

For the engineer on call when tracking events are late or missing.

## Alert: EventLagHigh

The consumer group `tracking-writer` is more than 50,000 messages behind on the topic `parcel-events`.

1. Open the dashboard "Tracking / Pipeline" and check whether the lag grows or shrinks.
2. If it shrinks, wait. After a peak the group recovers about 4,000 messages per second.
3. If it grows, look for one partition that is stuck: `kafka-consumer-groups --describe --group tracking-writer`.
4. Restart only the pod that owns the stuck partition. A restart of the whole deployment triggers a rebalance and makes the lag worse.

## Alert: EventsRejected

Messages that cannot be read go to the topic `parcel-events-dead`. Look at the header `x-reject-reason`. The usual cause is a depot scanner with an old firmware that sends the weight in kilograms. Fix the scanner, then replay with `aurora events replay --from-dead-letter --depot <id>`.

## Alert: DuplicateDeliveries

Merchants see the same delivery twice when a webhook answered too late and was sent again. Nothing is wrong in our data. Point them to the paragraph on `event_id` in the webhook guide.

## Escalation

After 30 minutes without progress call the platform lead. Between 22:00 and 06:00 call only if deliveries are blocked.
