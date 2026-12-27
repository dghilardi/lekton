+++
source_id = "aurora-platform"
tags = ["routing", "architecture"]
+++
# Route Planner

The route planner decides which driver delivers which parcel, and in what order.

## How a plan is made

At 04:30 the planner reads the parcels expected in each depot, groups them by area and builds one route for each vehicle. It starts from a simple nearest-neighbour route and improves it by moving and swapping stops until the time is over. Plans are stored in PostgreSQL and sent to the driver app at 05:15.

## Time windows

Express parcels have a window of two hours, standard parcels the whole day. The solver treats express windows as fixed and never breaks them. If no vehicle can respect them all, planning fails for that depot with `RTE-2203` and the dispatcher must decide.

## Replanning during the day

When a driver reports a closed road or a broken vehicle, the planner computes again only the stops not yet served. Stops within the next 20 minutes do not move, because the recipients were already told.

## Configuration

- `ROUTE_SOLVER_TIMEOUT_MS`: time to improve each depot, 90000 by default. Longer runs rarely save more than 1% of the distance.
- `ROUTE_MAX_STOPS`: stops for each vehicle, 140 by default.
- `ROUTE_TRAFFIC_PROVIDER`: `historical` or `live`. Live traffic costs one request for each stop.

## Why not a commercial solver

We compared two commercial solvers in 2025. They saved 2% of the distance, but could not explain why a stop moved to another vehicle, and dispatchers did not trust them.
