---
id: "01a2248d-6e64-7568-8ae0-f810828e944f"
key: "REQ-12"
grounds: ["F-11"]
title: "A wait for a slot says why it waits and when it ends, and a wait that cannot end is refused at once"
---
While a command waits for a slot, it says on stderr why it waits, who holds the slots and how many are ahead: when the wait begins, when that changes, and again from time to time. When the slot comes after a wait, it says so and how long the wait took. When the wait runs out or is stopped by a signal, the sentence carries the last reason, and the place in the line is given up and recorded with why.

A slot that cannot come by waiting is refused at once, with an exit code of its own, by `run` and by `acquire` with or without `--wait`. A `run` inside a command that already runs in a slot of the class it wants takes no slot of its own and runs there. When lanectl cannot tell whether it is inside one, it says so and waits in line as before.

What a job waited for is part of its record.
