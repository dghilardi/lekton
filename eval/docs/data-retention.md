+++
source_id = "aurora-operations"
tags = ["privacy", "compliance"]
+++
# Data Retention

How long Aurora keeps each kind of data, and what happens after.

| Data | Kept for | Then |
|------|----------|------|
| Tracking events | 13 months | Deleted |
| Proof-of-delivery photos | 90 days | Deleted |
| Signatures of the recipient | 24 months | Deleted |
| Recipient name, address and phone | 6 months after delivery | Made anonymous |
| Invoices | 10 years | Archived offline |
| Driver positions | 30 days | Reduced to the daily distance |

## Requests to delete personal data

A recipient can ask to delete their data at any time. Support opens a ticket of type "Erasure" and the job `erasure-worker` runs every night. The request must be closed within 30 days. Invoices are excluded, because the law requires them.

## Legal hold

When a parcel is part of a dispute, add the tag `legal-hold` to the shipment. The deletion jobs skip it until the tag is removed.
