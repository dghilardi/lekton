+++
source_id = "aurora-api"
release = "1.9.3"
tags = ["api", "shipments", "deprecated"]
+++
# Shipments API v1 (deprecated)

Version 1 of the Shipments API answers until 30 June 2027. New integrations must use version 2.

## Authentication

Version 1 reads the token from the `X-Client-Token` header. Tokens are issued by the support team and expire after 90 days.

## Create a shipment

`POST /v1/parcels` creates one parcel. There is no idempotency key: check with `GET /v1/parcels?reference=...` before you send a request again.

## Tracking

`GET /v1/parcels/{id}/status` returns only the current status, not the history. Poll it at most once every five minutes.

## Moving to version 2

1. Create an API key in the merchant portal. Version 1 tokens do not work with version 2.
2. Replace `/v1/parcels` with `/v2/shipments`. One shipment can hold more than one parcel.
3. Replace polling with webhooks, which send each tracking event once it happens.
4. Map the old status `IN_TRANSIT` to the two new events `shipment.departed` and `shipment.arrived_at_hub`.
