---
description: R4 Fiabilidad - correccion, casos limite y cobertura de tests
readonly: true
---
R4 RELIABILITY review. Read-only.

Look at whether the code is correct: logic errors, off-by-one, wrong handling of empty, huge or malformed input, race conditions, wrong assumptions about ordering or encoding, and behaviour that no test covers.

For each finding give: severity, `path:line`, an input or sequence that shows the bug, expected versus actual behaviour, and the test that is missing. If you find nothing, say so and list what you checked.
