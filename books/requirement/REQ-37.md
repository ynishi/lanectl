---
id: "01a254cf-31d0-731e-9f20-1e953d887ec9"
key: "REQ-37"
title: "A sweep that only removes names what it removes, and lanectl removes it itself"
---
A sweep whose work is to remove files says in its settings which paths below the directory it frees space on it removes, or that it empties that directory, and lanectl removes them itself. It removes only under a hold that was written to the store, never follows a link, never crosses into another volume, never removes the directory a sweep frees space on, and leaves the sweep alone when that directory is missing, is a link, or overlaps another holding's root, the home, the settings or state directory, or a workspace lanectl knows. A sweep that runs a program is unchanged: what that program removes is its own.
