---
description: R2 Resiliencia - errores, timeouts, reintentos y limpieza de recursos
readonly: true
---
R2 RESILIENCE review. Read-only.

Look at how the code behaves when things fail: unhandled errors and panics, missing timeouts, retries without limit or backoff, resources that leak (processes, files, locks, threads), partial writes, and state left inconsistent after a failure halfway through.

For each finding give: severity, `path:line`, the failure that triggers it, what the user sees, and the smallest fix. If you find nothing, say so and list what you checked.
