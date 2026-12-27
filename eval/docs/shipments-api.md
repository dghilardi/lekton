+++
source_id = "aurora-api"
release = "2.4.0"
tags = ["api", "shipments"]
+++
# Shipments API

The Shipments API v2 creates parcels, returns their tracking events and cancels them before pickup. All endpoints live under `https://api.aurora.example/v2` and speak JSON.

## Authentication

Send the header `Authorization: Bearer <key>`. A key belongs to one merchant account and has the scope `shipments:read` or `shipments:write`. Keys do not expire, but a key that has not been used for 180 days is disabled and must be created again from the merchant portal.

## Create a shipment

`POST /v2/shipments` takes the recipient, the parcels and the service level. The response has the `shipment_id` and one `parcel_id` for each parcel.

Send an `Idempotency-Key` header with every creation. If the same key arrives again within 24 hours, the API returns the first response and creates nothing. Without the header, a retry after a timeout can create a second shipment.

The field `service_level` is one of `standard`, `express` or `locker`. With `locker`, the field `locker_id` is required and the parcel cannot be larger than 60 x 40 x 38 cm.

## Tracking events

`GET /v2/shipments/{shipment_id}/events` returns the events from the newest to the oldest, 50 at a time. When there are more, the response has a `next_cursor` to send back as the `cursor` parameter. A cursor is valid for one hour.

## Cancel a shipment

`DELETE /v2/shipments/{shipment_id}` works until the driver collects the parcel. After that it answers with status 409 and the code `SHP-1019`: ask for a return instead.

## Limits

Each key can send 120 requests per minute. Above the limit the API answers 429 with a `Retry-After` header in seconds. Batch creation accepts up to 200 shipments in one request and counts as ten requests.
