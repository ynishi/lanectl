---
id: "01a2203f-20ff-7225-8574-e30b2c68f00e"
key: "REQ-9"
grounds: ["F-8"]
title: "A resource that stays short is reported once, its recovery is reported once, and a set reaction runs"
---
lanectl reads the free disk space, the available memory and the swap in use at a set interval. When a reading has stayed past its limit for a set time, lanectl records an alert once and runs the reaction set for that resource. While the shortage lasts it repeats the alert at a longer interval. When the reading is back past a second limit, it records the recovery once. A reading that cannot be taken changes nothing, and is itself reported when it keeps failing.
