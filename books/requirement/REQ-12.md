---
id: "01a2248d-6e64-7568-8ae0-f810828e944f"
key: "REQ-12"
grounds: ["F-11"]
title: "A wait for a slot says why it waits and when it ends, and a wait that cannot end is refused at once"
---
While a command waits for a slot, it says on stderr why it waits, who holds the slots and how many are ahead: when the wait begins, when that changes, and again from time to time. When the slot comes after a wait, it says so and how long the wait took. When the wait runs out or is stopped by a signal, the sentence carries the last reason, and the place in the line is given up and recorded with why.

A slot that cannot come by waiting is refused at once, with an exit code of its own, by `run` and by `acquire` with or without `--wait`. A `run` inside a command that already runs in a slot of the class it wants takes no slot of its own and runs there. When lanectl cannot tell whether it is inside one, it says so and waits in line as before.

What a job waited for is part of its record.

A caller can wait without a limit of time, when it says so, and can read the record: the jobs with how long each waited and ran and how it ended, and the events of the jobs and of the daemon in order. A caller can also stay connected until another session's job, lease or owner has ended, and is then told how; that it had ended already, or that no such thing is on record, is told apart from having waited for it. What these commands say about a job agrees with `status`: a job whose holder is gone counts as ended even when nothing has recorded that yet.
