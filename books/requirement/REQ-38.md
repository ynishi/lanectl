---
id: "01a2550f-03a4-73f2-9866-f2dd93ed6f65"
key: "REQ-38"
title: "Whether the machine is under load is the memory pressure the operating system reports, not an amount of memory or swap"
---
lanectl judges the load of the machine (the burst of a lane, and an alert on load) by the stage of memory pressure the operating system reports: normal, elevated or critical. The swap in use and the memory available are amounts of capacity: swap stays full of pages nobody uses while the pressure is normal, so an amount never opens or shuts the burst. A stage that cannot be read is not known, never normal. A settings file written before the pressure could be watched keeps loading: its burst is judged by the pressure all the same.
