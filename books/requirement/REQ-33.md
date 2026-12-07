---
id: "01a250cb-5cec-7040-ba64-666d4fdb11bd"
key: "REQ-33"
title: "Space that no holding accounts for is reported, and nothing is removed for it"
---
On a schedule lanectl measures the size of every root in the ledger and the largest directories under the scan roots. A path under no root of the ledger is unaccounted, and lanectl records a disk_unaccounted event with its path and size, as a warning. The census only reads; it never removes anything.
