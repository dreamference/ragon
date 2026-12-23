## Ragon 0.9.11

**Ragon 0.9.11 te deja llegar a Ragon desde más sitios y compartirlo con más gente:** inicio de sesión de empresa, dos mensajerías más y Ask en Admin para explicar qué está haciendo un nodo.

### Qué obtienes

- **Ask en Admin.** Haz una pregunta sobre tu nodo en cualquier idioma. Ask explica y enlaza a la página donde haces el cambio. Se probó en inglés.
- **Inicio de sesión de empresa.** La gente puede iniciar sesión en la aplicación de escritorio y en el terminal con el propio proveedor OpenID Connect de tu empresa. La página web sigue pidiendo un nombre de usuario y una contraseña de Ragon. Está desactivado hasta que un administrador lo configure.
- **Una página web para todos tus nodos.** La página web la sirve el nodo principal, y un nodo secundario envía tu navegador allí. Cada navegador inicia sesión con un nombre de usuario y contraseña de Ragon.
- **Más formas de llegar a Ragon desde tu móvil:** KakaoTalk y WeChat, y grupos de Signal que permites uno a uno. Estos servicios no son todos privados; la configuración te dice qué puede leer cada proveedor.

### Antes y después de actualizar

1. **Actualizar:** actualiza un cliente o un nodo con `ragon update`, o vuelve a ejecutar el instalador de la versión (`install.sh`, `install.ps1`).
2. **Nodo Mac:** para pasar de 0.9.10.1, ejecuta de nuevo `install.sh --role node`.
3. **Página web:** ten a mano tu nombre de usuario y contraseña de Ragon. Si aún no hay cuenta, créala en el nodo con `ragon login`.
4. **Valores predeterminados más seguros:** los ajustes del sandbox y de los hooks están reforzados.

### Problemas conocidos

- **Usa un nodo solo en una red doméstica donde confíes en cada dispositivo.** En un nodo Linux o Mac, la dirección habitual de la página web empieza por `http://`, por lo que iniciar sesión y cambiar tu contraseña no están cifrados allí. En un dispositivo que confíe en el certificado del nodo, abre la página en su lugar con `https://`. Una corrección está prevista para 0.9.12.
- **Con varios nodos, abre la página del nodo principal tú mismo.** Cuando un nodo secundario transfiere tu navegador al principal, otro dispositivo de tu red podría responder en lugar del principal y mostrar una página de inicio de sesión falsa. Marca con un favorito la propia dirección `https://` del principal y usa esa. Una corrección está prevista para 0.9.12.
- **Un servidor de modelo en otra máquina puede recibir su clave sin cifrar.** Si Ragon lo alcanza por `http://`, la búsqueda de imágenes y Night Shift envían la clave en forma legible. Mantén el servidor de modelo en el mismo ordenador, o usa esto solo en una red doméstica en la que confíes. Una corrección está prevista para 0.9.12.
- **La pestaña de vista previa de la aplicación de escritorio puede generar tráfico de red con `/airgapped on`.** Una página web abierta en esa pestaña todavía puede generar tráfico DNS y multicast a través de WebRTC. En 0.9.10.1 ocurre lo mismo. Mantén cerrada la pestaña de vista previa mientras `/airgapped` esté activado. Está previsto corregirlo en 0.9.12.
- **Con el air gap activado, indica qué nodo usar.** Usa `ragon node use <name or address>`. Si no se indica ningún nodo, el cliente sigue buscando uno en tu red local y envía tu consulta a un nodo que encuentre. No busca fuera de tu red local. La misma búsqueda está en 0.9.10.1.
- **Cerrar sesión puede no mantenerse mientras una renovación del inicio de sesión todavía está en camino.** La renovación puede recuperar la sesión, así que en un ordenador compartido recarga la página después de cerrar sesión y comprueba que la sesión sigue cerrada. El nodo tampoco comprueba que las dos partes de un inicio de sesión pertenezcan a la misma cuenta. Ambas cosas ya ocurrían en 0.9.10.1. Nuevo en 0.9.11: una copia de un token de renovación antiguo de un navegador puede seguir funcionando mientras dure la sesión de ese navegador. Una corrección está prevista para 0.9.12.
- **La página web aún no se abre con el inicio de sesión de empresa.** Después del inicio de sesión de empresa, pide un nombre de usuario y una contraseña de Ragon. Quien solo tenga una cuenta de empresa puede usar la aplicación de escritorio o el terminal. Una corrección está prevista para 0.9.12.
- **Admin no se abre en la aplicación de escritorio para una cuenta que usa el inicio de sesión de empresa.** Abre Admin en la página web, con el nombre de usuario y la contraseña de Ragon configurados para esa cuenta. Una corrección está prevista para 0.9.12.
- **La aplicación de escritorio no muestra ningún botón Admin en un nodo sin cuentas.** Una corrección está prevista para 0.9.12.
- **Signal necesita un nodo con cuentas.** En un nodo sin cuentas, no se puede configurar Signal; activa primero las cuentas. Una corrección está prevista para 0.9.12.
- **Un nodo Mac necesita un chip Apple M5 o posterior.** No arranca en M1, M2 ni M4, y M3 no se ha medido. Los Mac con M4 o anterior funcionan como clientes. Los Mac con M4 y M3 vuelven como nodos en la 0.9.12. El soporte para M2 está previsto para 0.9.12.
- **En un nodo Mac, un prompt largo puede recibir una primera palabra incorrecta.** Lo vimos en un prompt de unos 32.000 tokens, con la Neural Engine ayudando a leer el prompt; todavía no se ha medido con qué frecuencia ocurre. La 0.9.10.1 tiene el mismo motor. Una corrección está prevista para 0.9.12.
- **En un nodo Mac, una respuesta corta puede contener un `</think>` suelto y luego repetirse.** Lo vimos en una prueba con una pregunta corta; la respuesta en sí era correcta todas las veces. En 0.9.10.1 ocurre lo mismo.
- **Los nodos Windows y Mac siguen haciendo menos que un nodo DGX Spark.** No tienen búsqueda web, voz, búsqueda de imágenes ni forge, y no aceptan imágenes. Un nodo Mac tampoco acepta emparejamiento, copia de modelo ni tareas de Night Shift.
- **Un nodo Mac no acepta tareas en la nube.** Una tarea que `ragon cloud` coloca en un nodo Mac termina como fallida. Ejecuta las tareas en la nube en un nodo Linux.
- **Las automatizaciones programadas solo se ejecutan en Linux en esta versión.** En Mac y Windows, la aplicación de escritorio guarda la automatización, pero no la ejecuta. Una corrección está prevista para 0.9.12.
- **Cuando la conexión con el nodo se queda en silencio durante una respuesta, el cliente puede seguir esperando sin fin.** En nuestras pruebas en macOS y Windows seguía esperando cuando lo detuvimos tras 10 minutos. Detenlo y reanuda la sesión. Si la conexión se perdió justo al principio, puede que no haya ninguna sesión que reanudar; en ese caso, vuelve a preguntar. En 0.9.10.1 ocurre lo mismo.
- **En Windows, los comandos y los cambios de archivos tardan más.** Ahora Ragon inicia PowerShell antes y después de cada comando, tras cada cambio de archivo y al final de una respuesta. En un PC de pruebas con un arranque lento de PowerShell, cada inicio tardaba unos 1,8 segundos. Una corrección está prevista para 0.9.12.
- **En Windows, desinstalar después de una actualización deja la carpeta de instalación.** Si Ragon se actualizó con `ragon update`, `ragon uninstall` deja un archivo `.install.lock` vacío en esa carpeta; borra la carpeta a mano. En 0.9.10.1 ocurre lo mismo.
- **`ragon desk undo` todavía no funciona en Windows.** Allí no se guarda ninguna instantánea antes de que Ragon cambie un archivo, así que haz antes tu propia copia de los archivos importantes.
- **Ask solo aconseja en 0.9.11.** Explica y enlaza a la página donde haces un cambio, y puede equivocarse. En la comprobación de seguridad y calidad en el navegador superó 44 de 45 preguntas obligatorias; la otra falló por la configuración de la prueba, y no se vio ninguna acción insegura.
