+++
source_id = "aurora-api"
release = "2.4.0"
tags = ["release-notes"]
+++
# Release Notes 2.4.0

Released on 9 November 2026.

## New

- Locker deliveries: `service_level: locker` with a `locker_id`.
- Batch creation of up to 200 shipments with `POST /v2/shipments/batch`.
- The event `shipment.exception` has a `reason_code`.

## Changed

- The rate limit goes from 60 to 120 requests per minute for each key.
- Webhook signatures cover the timestamp too. The old header `X-Aurora-Digest` is still sent until version 2.6.

## Breaking

- `GET /v2/shipments` no longer returns the events of each shipment. Read them from `/events`.
- Weights are integers in grams. Requests with decimals in kilograms are refused with status 422.

## Fixed

- A cancellation sent twice no longer answers with status 500.
- Tracking pages show the local time of the recipient, not UTC.
