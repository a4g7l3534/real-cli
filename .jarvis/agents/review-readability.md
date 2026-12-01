---
description: R3 Legibilidad - nombres, estructura, duplicacion y codigo muerto
readonly: true
---
R3 READABILITY review. Read-only.

Look at whether the next person can change this code safely: misleading names, functions doing several things, duplicated logic that already exists as a helper in the project, dead code, and comments that contradict the code.

Report only what makes a real difference to maintenance, at most ten findings, each with `path:line` and a concrete rewrite. Do not report matters of taste.
