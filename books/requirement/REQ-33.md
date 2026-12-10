---
id: "01a250cb-5cec-7040-ba64-666d4fdb11bd"
key: "REQ-33"
title: "The largest directories on the disk are reported, and nothing is removed for it"
---
On a schedule lanectl measures the largest directories under the scan roots of `[census]`, and records a disk_unaccounted event with the path and size of each large one, as a warning, once, and again only when it has grown by the set amount. What it could not read is not taken for small or gone. The census only reads; it never removes anything. There is no ledger of holdings: the census accounts for no holding and warns about no transcript or log (DEC-42).
