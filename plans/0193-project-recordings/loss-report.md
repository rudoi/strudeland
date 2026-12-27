# Loss check

About 50 requirements, checks and messages of the brief, the handoff and the first proposal have a
place in a stage file.

Restored: the closing steps and the STOP.json rule (000), the handoff's export command (005), a
moved project in the app and the decode rate (004), micro cases for 16-bit, float, sends, duck and
bus, and `legato` (002), the render time of long takes (005).

Changed on purpose: the name was settled in refine; recordings are placed on whole frames; the
hap's duration stays in the job and only the source follows the slice; the app registers sounds
only after a successful evaluate; the host's `getSound` stays a stub, since the new line does not
need it.

Accepted: superdough keeps decoded buffers until a reload (proposal, Risks).
