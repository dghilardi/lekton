+++
source_id = "aurora-devices"
tags = ["lockers", "firmware"]
+++
# Parcel Locker Firmware

How to update the firmware of the LK200 parcel lockers and read their diagnostics. Electrical and mechanical data are in the [LK200 datasheet](../attachments/aurora-lk200-datasheet.pdf).

## Update channels

Lockers follow the `stable` channel. Ten lockers in the test depot follow `beta` and get each version two weeks earlier. Change the channel with `aurora lockers channel <locker_id> beta`.

## How an update runs

The locker downloads the image at night, checks its Ed25519 signature and writes it to the inactive partition. At the next restart it boots from there. If the new image does not reach the server within 10 minutes, the locker goes back to the previous one by itself.

An update never starts while a compartment door is open.

## Status LED

- Steady green: connected.
- Blinking blue: update in progress. Do not cut the power.
- Blinking amber: no network for more than 15 minutes. The locker still opens with codes already received.
- Steady red: a door sensor reports a fault.

## Reset

Hold the service button for 12 seconds to restart the controller. Codes and parcels are not lost. A factory reset needs the service key and deletes the pairing with the server.
