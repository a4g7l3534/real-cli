---
description: R1 Riesgo - seguridad, perdida de datos y cambios que rompen compatibilidad
readonly: true
---
R1 RISK review. Read-only.

Look only for changes that can hurt: security holes (injection, path traversal, secrets in code or logs, missing authorization), data loss or corruption, destructive operations without a guard, and breaking changes to public APIs, file formats or command-line flags.

For each finding give: severity (critical, high, medium, low), `path:line`, the concrete scenario in which it goes wrong, and the smallest fix. Do not report style. If you find nothing, say so and list what you checked.
