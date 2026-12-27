+++
source_id = "aurora-api"
release = "2.4.0"
tags = ["api", "webhooks"]
+++
# Webhooks

A webhook calls your server when something happens to a shipment, so you do not need to poll the API.

## Register an endpoint

Add the URL in the merchant portal under Developers, or call `POST /v2/webhook-endpoints`. The URL must use HTTPS. Each account can have up to five endpoints, and each one can subscribe to a subset of the events.

## Events

- `shipment.created`: the label is ready.
- `shipment.departed`: the parcel left the pickup hub.
- `shipment.out_for_delivery`: the driver has the parcel.
- `shipment.delivered`: the event has the name of the signer or the locker compartment.
- `shipment.exception`: the delivery failed. The field `reason_code` says why.

## Verify the signature

Every call has the header `X-Aurora-Signature`, with a timestamp and an HMAC-SHA256 of the timestamp and the raw body, computed with the signing secret of the endpoint. Compute it again on the bytes you received, before any JSON parsing, and compare the two in constant time. Refuse calls whose timestamp is older than five minutes, so a recorded call cannot be sent again.

## Retries

Your server must answer with a 2xx status within 10 seconds. Otherwise Aurora tries again up to 8 times over 24 hours, with growing pauses. After three days of failures the endpoint is disabled and the account owner gets an email.

The same event can arrive twice. Store the `event_id` and ignore the ones already processed.
