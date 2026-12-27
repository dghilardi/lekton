+++
source_id = "aurora-api"
release = "2.4.0"
tags = ["api", "troubleshooting"]
+++
# Error Codes

Every error response has a `code`, a `message` for people and a `request_id` to give to support.

## Shipments

| Code | Meaning | What to do |
|------|---------|------------|
| `SHP-1007` | The address could not be geocoded | Check the postal code and the country, or send `latitude` and `longitude` |
| `SHP-1012` | The parcel is above the weight limit of the service | Use a freight service or split the parcel |
| `SHP-1019` | The shipment was already collected | Ask for a return instead of a cancellation |

## Labels

| Code | Meaning | What to do |
|------|---------|------------|
| `LBL-4012` | The printer does not support the requested resolution | Set `LABEL_DPI` to 203 or use a printer with 300 dpi |
| `LBL-4015` | The label was already voided | Create the label again |

## Routes

| Code | Meaning | What to do |
|------|---------|------------|
| `RTE-2203` | No vehicle can respect all the time windows | Widen the windows or add a vehicle to the depot |
| `RTE-2210` | The solver ran out of time | Raise `ROUTE_SOLVER_TIMEOUT_MS` or plan smaller areas |

## Authentication

| Code | Meaning | What to do |
|------|---------|------------|
| `AUTH-0031` | The key does not have the scope for this endpoint | Create a key with `shipments:write` |
| `AUTH-0034` | The key was disabled because it was not used | Create a new key |
