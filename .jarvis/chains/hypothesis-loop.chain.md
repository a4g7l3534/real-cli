---
name: hypothesis-loop
description: Bucle de hipotesis - explorar el fallo, juzgar la causa por dos vias y verificar
---

## gentle-explore

output: observations.md
progress: true

Reproduce or locate the problem described in the review tree. Write the observations and up to three hypotheses, each with the prediction that would confirm or refute it.

## jd-judge-a

output: judge-a.md
progress: true

Read observations.md. For each hypothesis, check the evidence in the code that supports it and give a verdict.

## jd-judge-b

output: judge-b.md
progress: true

Read observations.md. For each hypothesis, look for the evidence that refutes it and give a verdict.

## gentle-verify

output: verdict.md
progress: true

Read the three earlier reports. State which hypothesis stands, what evidence settles it, and the smallest fix the controller should apply.
