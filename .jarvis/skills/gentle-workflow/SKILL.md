---
name: gentle-workflow
description: Flujo explorar -> implementar -> verificar con subagentes para un cambio de tamano medio
---
# Gentle workflow

Use it when a change touches more than one file and you want an independent check before saying it is done.

1. **Explorar.** Launch `gentle-explore` with the precise question (what has to change and where). Several explorers can run in parallel with `subagent {"tasks":[...]}` when the questions are independent.
2. **Planear.** With the map in hand, write the todo list. One item per file or per behaviour.
3. **Implementar.** Do it yourself or hand each bounded piece to `gentle-worker`, giving it the exact files it may touch. Never give two workers the same file.
4. **Verificar.** Launch `gentle-verify` with the claim ("X now does Y") and the list of changed files. It is read-only and did not write the change.
5. **Cerrar.** Fix what the verifier proved, rerun the build and tests yourself, and report to the user what changed and what was verified.

Rules: the subagents see nothing of your conversation, so every task has to carry the goal, the paths and the definition of done. Read their reports critically; they are evidence, not truth.
