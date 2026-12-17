## Ragon 0.9.10.1

**Ragon 0.9.10.1 añade dos nodos: un PC con Windows 11 y AMD Ryzen AI Max, y un Mac con Apple silicon (M5 Max, M5 Pro).** Ambos sirven el mismo modelo que los demás nodos, y los clientes de tu red los encuentran por sí solos. Los motores son los de 0.9.10, sin cambios.

### Qué obtienes

- **Nodo Windows:** `install.ps1 -Role node` instala el nodo como un servicio de Windows que arranca con el PC, aunque nadie haya iniciado sesión. Los clientes lo encuentran en una red privada, se emparejan con él, ejecutan trabajos en él y le entregan tareas de Night Shift; un nodo DGX Spark puede copiarle su modelo (`sync-model`, que se reanuda por hash tras una interrupción). El servicio detiene el motor cuando al PC le falta memoria y lo reinicia cuando la memoria vuelve.
- **Nodo Mac con Apple silicon:** `install.sh --role node` en macOS 27.2 o posterior instala el nodo como un servicio del sistema que arranca con el Mac, aunque nadie haya iniciado sesión, y sirve el modelo a tu red local en el puerto `8000`.
- **Emparejamiento y Night Shift desde cualquier cliente:** los clientes de Linux, macOS y Windows se emparejan con un nodo y le entregan tareas de Night Shift solo con `ragon`, sin `ragon-admin`.

### Antes y después de actualizar

1. **Actualizar:** actualiza un cliente o un nodo Windows con `ragon update`, o vuelve a ejecutar el instalador de la versión (`install.sh`, `install.ps1`).
2. **Nodo Mac:** actualízalo ejecutando de nuevo `install.sh --role node`; `ragon update` en el Mac solo actualiza tu propio cliente.
3. **Nodo Windows tras un corte de luz:** algunos PC se quedan apagados cuando vuelve la corriente. Activa "restore on AC power loss" (restaurar tras un corte de corriente, o el mismo ajuste con otro nombre) en el firmware del PC, o pulsa una vez el botón de encendido; el servicio del nodo arranca entonces solo, sin que nadie haya iniciado sesión.

### Seguridad

- **Corregido: un cliente de la red podía superar la comprobación de la primera cuenta.** La puerta del modelo y el servicio de cuentas leían los encabezados de las solicitudes de forma distinta, así que una solicitud desde la red podía pasar por local. 0.9.10 tiene este fallo: actualiza todos los nodos y clientes.

### Problemas conocidos

- **Nodo Windows sin búsqueda web, voz, búsqueda de imágenes ni forge:** el nodo sirve el modelo, los trabajos y Night Shift; estas cuatro funciones llegan en 0.9.11. La búsqueda web propia de un cliente sigue funcionando.
- **Nodo Windows, se comprobará en 0.9.11:** la auditoría de red (`ragon-admin audit egress`), la entrada de imágenes y la salida estructurada, y sus cifras de memoria más allá del reposo. Un turno largo de Work tardó allí 191 s; en 0.9.11 llega un límite de tiempo fijado para el nodo.
- **Nodo Mac: solo sirve el modelo.** No ejecuta trabajos, no acepta emparejamiento, copia de modelo ni tareas de Night Shift, y aún no tiene mensajería del móvil, búsqueda web, voz, búsqueda de imágenes, forge ni auditoría de red; llegan en 0.9.11, junto con sus cifras de memoria. Úsalo solo en una red de confianza: como el motor Mac de 0.9.10, no comprueba ningún inicio de sesión ni clave de API en el puerto `8000`.
- **Memoria en reposo en Windows (W2)**: sin cambios desde 0.9.10; un motor inactivo con 32K de contexto ocupa entre 1,1 y 1,5 GiB más que el objetivo.
