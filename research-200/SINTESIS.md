# SINTESIS (reconstruida)
**Aviso de reconstrucción (2026-12-01): el corpus original `research-200/` nunca se versionó y se
perdió al clonar el repo; esta síntesis y los diez archivos 01..10 son una reconstrucción honesta a
partir de lo documentado en `CAMBIOS.md` (§9–§12) y de `.jarvis/skills/estilo-humano/SKILL.md` (las 20
reglas). No contienen extractos literales ni URLs salvo las que la propia documentación conserva; la
mayoría de fuentes se citan por nombre tal como aparecen en CAMBIOS.md. Los datos cuantitativos
(19%/14% en nombres, 94–98% de acierto en estilometría con corpus de referencia, F1 82,55 de los
detectores) provienen de CAMBIOS.md §11 tal cual.**

## 20 reglas documentadas (fuente canónica: `.jarvis/skills/estilo-humano/SKILL.md`)

1. Nombres con palabras completas del vocabulario del proyecto: sustantivo para datos, verbo para
   acción, adjetivo para estado. Los estudios miden 19% más rápido con palabras que con letras o
   abreviaturas, y 14% con descriptivos compuestos.
2. Abreviatura solo la que ya usa el dominio (`hp`, `cam`, `wrp`). Letra suelta solo si el valor se
   ve en la línea siguiente.
3. Nada de `data`, `temp`, `valor`, `cosa`, `helper`, `util`: si no hay término del dominio, el
   problema no está entendido.
4. Un comentario dice una razón que el código no dice. Nunca traduce la línea.
5. En la cabecera de una función va el contrato y los casos límite, no el detalle de implementación.
6. Comentario corto más enlace al issue o a la especificación, en vez de un ensayo dentro del archivo.
7. Commit en imperativo, asunto bajo 50 caracteres, sin punto final, línea en blanco, cuerpo a 72
   con el porqué. Si el asunto necesita "y", son dos commits.
8. No copiar convenciones de otro proyecto (`feat:`, `fix:`): se mira el log y se sigue lo que hay.
9. Un test por comportamiento, nombrado por el comportamiento. Si el nombre necesita "y", el test
   hace dos cosas.
10. Estructura dado-cuando-entonces con una aserción lógica; sin bucles ni condicionales en el test.
11. Nada de tests para subir cobertura ni tests de getters: se prueba lo que puede romper el contrato.
12. Antes de dar un arreglo por bueno, comprobar que el test falla al revertirlo.
13. Refactor en pasos pequeños que preservan comportamiento, compilando y verde en cada uno.
14. Sin diseño especulativo: la capa se construye cuando existe el segundo uso real.
15. Prosa sin metáforas gastadas, palabra corta, cortar lo que sobra, voz activa.
16. Idea principal primero, un párrafo una idea, sujeto cerca del verbo, un ejemplo concreto donde
    la frase se vuelve vaga.
17. El mismo término para la misma cosa en todo el proyecto; el término técnico se explica una vez.
18. La documentación dice qué es: tutorial, guía, referencia o explicación, sin mezclar los cuatro.
19. Planes, bitácoras, notas de sesión, logs de build e informes no son documentación ni van al repo.
20. Nada de esto prueba quién escribió el código: se aplica por el lector, no para parecer humano.

## Lo que la evidencia descartó (CAMBIOS.md §11)

- La estilometría atribuye autores con muestras de referencia (94–98% en su corpus).
- Los detectores de código generado fallan: ≈50% en general, mejor F1 82,55, frágiles ante el prompt.
- Pedir "parecer humano" empeora el código; escribir para el lector no.
- Estructura limpia + muchos tests + pocos comentarios también es de una persona.

## Fuentes documentadas

- Hofmeister et al. — estudio de identificadores y comprensión (citado en CAMBIOS.md §11).
- Schankin et al. — legibilidad y lectura de código (citado en CAMBIOS.md §11).
- Lawrie et al. (ICPC 2006 y posteriores) — identificadores completos vs abreviados (citado).
- Zhang et al. — naming y comprensión (citado en CAMBIOS.md §11).
- Ribeiro et al. — identificadores en program understanding (citado en CAMBIOS.md §11).
- Google Style Guides — https://google.github.io/styleguide/
- Stack Overflow blog / engineering guides (citado en CAMBIOS.md §11).
- Chris Beams — "How to Write a Git Commit Message" — https://cbeams.github.io/git-commit/
- Erlang/OTP documentation conventions — https://www.erlang.org/doc/system/documentation.html
- Fowler — Refactoring, https://refactoring.com
- Orwell — "Politics and the English Language" (1946) y plainlanguage.gov
- Diátaxis — https://diataxis.fr (tutorial / how-to / reference / explanation)
- Google Testing Blog — https://testing.googleblog.com (tests de comportamiento)
