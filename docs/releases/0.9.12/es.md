## Ragon 0.9.12

**Ragon 0.9.12 actualiza el aislamiento del navegador en los nodos y los informes al teléfono de las tareas programadas.**

### Qué obtienes

- **Cuando cierras la sesión en la página web, la sesión queda cerrada.** En 0.9.11, una renovación de la sesión que aún estaba en camino podía recuperarla. También se han corregido los demás límites de la renovación de la sesión de 0.9.11: una copia antigua del token de renovación de un navegador deja de funcionar unos 30 segundos después de ser sustituida, y una renovación que responde para otra cuenta termina la sesión. Una interrupción breve del servicio de cuentas mientras la página renueva tu sesión no la cierra.

### Antes y después de actualizar

- **Una máquina Linux que añadiste con `ragon-admin node add` ahora solo responde a su nodo principal y a sí misma.** Antes seguía respondiendo a cualquiera de tu red. Su propia página web, la aplicación de escritorio y `ragon` siguen funcionando en la propia máquina. Si la añadiste con 0.9.11 o una versión anterior, ejecuta `ragon-admin node add` otra vez en el nodo principal cuando las dos máquinas tengan esta versión.
- **Tu navegador personal no se toca en un nodo.** Aunque trabajes directamente en un nodo con pantalla, las sesiones de navegador en una máquina con un archivo `node-id` ahora usan siempre el navegador limpio de Ragon en lugar de conectarse a tu propio navegador.
- **Los resultados de las tareas programadas solo llegan a un teléfono emparejado si lo activas para esa tarea.** Después de actualizar, los informes al teléfono de las automatizaciones están desactivados de forma predeterminada; añade `bridge = true` al principio de `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` muestra el identificador) en cada tarea que deba enviar resultados a tu teléfono.

### Problemas conocidos

- **El advisor en dos DGX Spark lee despacio las preguntas largas.** Ahora mantiene sus pesos en 8 bits, con lo que escribe más rápido pero lee una pregunta unas 1,8 veces más despacio que con 16 bits: 206 s frente a 116 s para 40.000 tokens (dos DGX Spark, medianas de diez preguntas; [todas las cifras](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). La próxima versión lo corrige. Si sueles hacer preguntas largas, pon `advisor_8bit_weights = false` en `[features]` en la configuración de Dreamference de las dos máquinas y ejecuta `ragon-admin advisor setup` otra vez en ambas.
- **No hay ninguna aplicación de escritorio nueva para Windows on Arm.** Esta versión no incluye aplicación de escritorio para equipos Windows con procesador Arm; una aplicación que ya tengas se queda tal como está, sin cambios ni eliminación. El programa de terminal `ragon` está incluido para estos equipos.
