---
id: "01a21b0b-f724-708b-988e-ce371a7e59e8"
key: "REQ-3"
grounds: ["F-2"]
title: "Slots go out within capacity, by priority and then by arrival, and a waiting job is told why"
---
A user declares the kinds of slot (resource classes) and how many of each a lane has. A job gets a slot only while its lane has room for its class. Among waiting jobs the one with the higher priority goes first, and among equals the one that arrived first. A job that waits is told how many are ahead of it and the reason it waits: the slots are taken and by whom, others are ahead, no lane can run it, or the only lane that could is turned off.
