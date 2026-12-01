---
name: estilo-humano
description: Reglas de escritura deducidas de 200 extractos con fuente (nombres, comentarios, commits, tests, refactor, prosa y documentacion)
---
# Estilo: escribir como escribe una persona que mantiene el proyecto

Sale de `research-200/` (200 extractos con fuente y URL, viajan dentro del exe). La evidencia cruda se consulta con la herramienta `estilo`: `estilo archivo=01` a `10`, o `estilo` sin argumentos para la sintesis.

1. Nombres con palabras completas del vocabulario del proyecto: sustantivo para datos, verbo para accion, adjetivo para estado. Los estudios miden 19% mas rapido con palabras que con letras o abreviaturas, y 14% con descriptivos compuestos.
2. Abreviatura solo la que ya usa el dominio (`hp`, `cam`, `wrp`). Letra suelta solo si el valor se ve en la linea siguiente.
3. Nada de `data`, `temp`, `valor`, `cosa`, `helper`, `util`: si no hay termino del dominio, el problema no esta entendido.
4. Un comentario dice una razon que el codigo no dice. Nunca traduce la linea. Se entiende sin leer el codigo; si no, se reescribe el comentario.
5. En la cabecera de una funcion va el contrato y los casos limite, no el detalle de implementacion.
6. Comentario corto mas enlace al issue o a la especificacion, en vez de un ensayo dentro del archivo.
7. Commit en imperativo, asunto bajo 50 caracteres, sin punto final, linea en blanco, cuerpo a 72 con el porque. Si el asunto necesita "y", son dos commits.
8. No copiar convenciones de otro proyecto (`feat:`, `fix:`): se mira el log y se sigue lo que hay.
9. Un test por comportamiento, nombrado por el comportamiento. Si el nombre necesita "y", el test hace dos cosas.
10. Estructura dado-cuando-entonces con una asercion logica; sin bucles ni condicionales dentro del test.
11. Nada de tests para subir cobertura ni tests de getters: se prueba lo que puede romper el contrato.
12. Antes de dar un arreglo por bueno, comprobar que el test falla al revertirlo.
13. Refactor en pasos pequenos que preservan comportamiento, con el proyecto compilando y los tests verdes en cada uno.
14. Sin diseno especulativo: la capa se construye cuando existe el segundo uso real.
15. Prosa sin metaforas gastadas, palabra corta, cortar lo que sobra, voz activa, palabra corriente antes que jerga.
16. Idea principal primero, un parrafo una idea, sujeto cerca del verbo, presente, un ejemplo concreto donde la frase se vuelve vaga.
17. El mismo termino para la misma cosa en todo el proyecto y en toda la respuesta; el termino tecnico se explica una vez.
18. La documentacion dice que es: tutorial, guia, referencia o explicacion, y no mezcla los cuatro.
19. Planes, bitacoras, notas de sesion, logs de build e informes no son documentacion ni van al repositorio.
20. Nada de esto prueba quien escribio el codigo: se aplica por el lector, no para parecer humano.
