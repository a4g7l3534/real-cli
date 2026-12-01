---
name: scientific-loop
description: Bucle de hipotesis para depurar - observar, formular, probar y descartar con evidencia
---
# Scientific loop

Para fallos cuya causa no es evidente. No se cambia codigo hasta tener una hipotesis confirmada.

1. **Observacion.** Reproduce el fallo y guarda el comando exacto y su salida.
2. **Hipotesis.** Escribe de una a tres hipotesis, cada una con la prediccion que la distingue: "si la causa es H1, al hacer X veremos Y".
3. **Experimento.** Ejecuta la prueba mas barata que separe las hipotesis. Las pruebas independientes pueden ir en paralelo con subagentes `explore`.
4. **Resultado.** Marca cada hipotesis como confirmada o refutada con la salida real. Una hipotesis refutada no se vuelve a probar.
5. **Repite** hasta que quede una sola hipotesis confirmada; entonces arregla la causa y vuelve a ejecutar la reproduccion del paso 1.

Hip confirmada sin experimento no cuenta: cada conclusion cita el comando y la salida que la sostiene.
