+++
source_id = "aurora-platform"
tags = ["labels", "printing"]
+++
# Label Printing

The label-printer service turns a shipment into a ZPL label and sends it to the printer of a packing station.

## Set up a station

1. Connect the printer to the wired network. Wireless printers lose jobs when the warehouse is busy.
2. Register it with `aurora printers add --name <station> --host <ip>`.
3. Print the test page with `aurora printers test <station>`. The barcode must scan from 30 cm.

The tested models and their firmware are in the [printer compatibility list](../attachments/printer-compatibility.txt).

## Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `LABEL_DPI` | `300` | Print resolution. Older printers need 203 |
| `LABEL_FORMAT` | `zpl` | `zpl` or `pdf` |
| `LABEL_QUEUE_MAX` | `500` | Jobs kept for each station before new ones are refused |

## Reprint and void

Reprinting gives the same barcode, so do not stick both labels on different parcels. To void a label use `aurora labels void <parcel_id>`. A voided barcode is refused by the sorting line.

## Smudged barcodes

If the scanners refuse many labels from one station, clean the print head with isopropyl alcohol, then lower the darkness by two steps. Replace the print head after 50 km of labels.
