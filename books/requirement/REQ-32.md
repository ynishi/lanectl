---
id: "01a250cb-5c1d-7140-81b9-521bbd5e489a"
key: "REQ-32"
title: "lanectl keeps a ledger of what holds the disk, and only the user writes it"
---
lanectl keeps the holders of disk space as a ledger in the [[holdings]] of its config. Each holding is a kind, a root, an owner, a retention and a way to reclaim. The kind is one of BuildOutput, WorkCopy, Transcript, Cache, ContainerStore and Log. Only the user writes the ledger; a repository cannot add a holding (as in REQ-11). A combination a kind does not allow, such as removing a Transcript or a size cap whose high mark is not above its low mark, is refused when the config is read.
