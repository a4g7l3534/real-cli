---
name: swarm-orchestration
description: Como repartir un objetivo grande entre subagentes en paralelo sin que se pisen
---
# Swarm orchestration

Use it when the goal does not fit in one context or splits into independent pieces.

**Split.** Cut the work so that no two agents write the same file. Reading can overlap, writing cannot. Three to five agents is usually the useful maximum.

**Brief.** Each agent starts with an empty context. Its task must carry: the goal, the exact paths, what is out of scope, the definition of done and the report format you want back.

**Launch.**
- Independent pieces whose results you need now: `subagent {"tasks":[{"agent":"explore","prompt":"..."},{"agent":"general","prompt":"..."}]}`. They run at the same time and you get every report in one answer.
- Long pieces while you keep working: `subagent {"agent":"general","prompt":"...","background":true}`. Their result arrives on its own; gather several with `subagent {"action":"wait","ids":["..."]}`.

**Coordinate.** Agents talk with `message`. Send a correction to one agent with its id, or a rule change to everyone with `"to":"todos"`. A background agent keeps its context after reporting, so a follow-up message is cheaper than a new agent.

**Integrate.** You own the result. Read every report, check the claims that matter against the code, run the build and the tests yourself, and stop the agents you no longer need with `subagent {"action":"stop","id":"..."}`.
