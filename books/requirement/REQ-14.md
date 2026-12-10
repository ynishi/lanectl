---
id: "01a22528-702a-7420-8311-336fe4120ee9"
key: "REQ-14"
grounds: ["F-13"]
title: "A shortage triggers its reactions at every round, a reaction keeps a cooldown of its own, and runs with the environment the settings give"
---
While a level of a rule stays short, its reactions are due at every round; a short blip is still filtered by the hold. Each reaction can say how long must pass from its last run before it runs again (its cooldown). A reaction without one runs at every round while the shortage lasts.

Nothing on the machine holds a reaction back: a held lease, a waiting job, a cleaning or a build does not stop it. A restart of the daemon or a change of the settings does not hold firing back, and a cooldown is kept across a restart.

A settings file that still writes the removed condition `when` is refused naming its key. Records of reactions an earlier version wrote still load. When the record needed to decide could not be read or written, the reaction does not run and that is recorded.

The settings can name environment variables for the commands of reactions.
