---
id: "01a21b0b-f811-77f4-9552-7b637497218f"
key: "REQ-5"
grounds: ["F-4"]
title: "What differs by build system and by machine is set, not coded"
---
What lanectl needs to know about a build system is one named set, a recipe: the files that mark a project of that kind, the resource class its builds take, the environment a build is given (how many jobs it may run in parallel, where a shared build cache is), how its heavy processes are recognised, and which daemons it leaves and how they are stopped. What may be removed to free disk space is not part of a recipe: it is set in `[space]` (REQ-43). lanectl ships recipes for common build systems, and a user changes them or adds one in configuration, without changing lanectl. A workspace that several recipes match gets all of them. Lanes, capacities, limits and intervals are configuration too, and lanectl can show the value in effect and where it came from.
