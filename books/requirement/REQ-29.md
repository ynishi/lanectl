---
id: "01a23886-be26-72ce-8a31-442511ab178e"
key: "REQ-29"
grounds: ["F-28"]
title: "The platforms are declared once, a test that needs an isolated machine runs only in one, and green is every gate passed on this tree"
---
The set of platforms lanectl supports, and the `target_os` each answers to, is written in one place. Everything that depends on the platform asks that place; a target that is not supported is a value that can be matched, and no code lists the supported platforms again to say what is not.

A test whose result depends on the processes of the machine is kept apart from every other test. It runs only where the processes of other users are not seen and the user is not root, on each platform, and it fails, and never passes, when it is run anywhere else. The isolation is checked every time, in both directions: a process of another user is seen outside it and not inside it.

Green is every gate passing on the work tree that is handed over. A gate is the checks that do not depend on a platform, or the checks of one platform. A gate that could not be run, one with no result, one made for another tree and one whose tree changed while it ran are not green. One function adds the gates up, and the check by hand and CI both call it.

`lanectl`, the settings, the store and the output of every command stay as they were.
