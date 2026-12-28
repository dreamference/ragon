<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Iguala a Anthropic y OpenAI en tu propio hardware.

Ragon es un agente de programación y un asistente de chat, que funciona en la terminal o en una app con ventana propia. Lee y edita tu proyecto y ejecuta los tests. El modelo se ejecuta en un equipo que tú controlas, al que se llama nodo. Trabaja en el propio nodo o conéctate a él desde otro equipo de tu red.

Es para desarrolladores que poseen o planean usar un DGX Spark, un PC con AMD Ryzen AI Max+ 395 o un equipo con Apple silicon, y que no quieren enviar su código a la nube.

[**Instalar**](#install) | [**Dar una estrella a Ragon en GitHub**](https://github.com/dreamference/ragon)

## Por qué Ragon

- **Sin cuenta en la nube.** Inicias sesión en tu propio nodo. Sin tarifas por token ni telemetría de uso. [Detalles de privacidad](https://ragon.dreamference.ai/docs/reference/privacy/).
- **La búsqueda web es opcional.** Cuando la pides tú o la pide el agente, la consulta se envía a un motor de búsqueda y puede incluir texto de tu proyecto.
- **Bloquea la red para los comandos del agente.** En Linux, escribe `/airgapped on`. En macOS, ejecuta `ragon airgapped default on` en una terminal y luego reinicia Ragon.
- **Comprueba las conexiones.** En un nodo Linux con `strace` instalado, `ragon-admin audit egress` muestra a qué destinos de red se conectó una sesión de prueba.
- **Código abierto, pesos gratuitos.** Ragon está licenciado bajo AGPL v3. Su modelo predeterminado es Qwen3.8-27B y los pesos se pueden descargar gratis.

<a name="install"></a>
## Instalar

Para ejecutar el modelo, elige tu nodo entre las opciones siguientes. ¿Ya tienes un nodo? Ve a los comandos de cliente. Cuenta con 44 GB de disco libre en el nodo; un nodo Linux o macOS descarga unos 20 GB de pesos del modelo.

La configuración del nodo requiere permisos de administrador. Puedes [leer antes el instalador de Linux y macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh).

### Nodo: DGX Spark o un sistema compatible de 128 GB

En DGX Spark, usa DGX OS 7 o una versión compatible de Ubuntu 24.04, con Docker y NVIDIA Container Toolkit. Para un PC con AMD Ryzen AI Max+ 395 y 128 GB que ejecute Ubuntu 24.04, sigue la [guía de configuración de AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) para reservar memoria gráfica y comprobar el kernel y Docker Engine antes de ejecutar el mismo comando.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Cuando el instalador indique que el servidor se ha iniciado, abre una terminal en tu proyecto y ejecuta `ragon`:

```bash
cd your-project && ragon
```

Si el equipo no reúne las condiciones para ser nodo, el instalador puede instalar solo el cliente, así que lee su resumen.

### Nodo: Equipo con Apple silicon y chip M5 o posterior

macOS 27.2 o posterior y Apple Command Line Tools (`xcode-select --install`). Añade `--dry-run` después de `--role node` para previsualizar los pasos.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Nodo: Windows 11 con AMD Ryzen AI Max+ 395 (64 GB o más)

Versión preliminar sin firma: Smart App Control debe estar desactivado. Ejecuta el comando en una ventana de PowerShell abierta como administrador. Un nodo Windows nuevo obtiene los pesos de su modelo desde un nodo Ragon con Linux ([guía del nodo Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Cliente: Linux o macOS

Linux (x86-64 o Arm64), o macOS 12 o posterior:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Cliente: Windows 11

Versión preliminar sin firma: Smart App Control debe estar desactivado.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Detalles: [qué necesita tu equipo](https://ragon.dreamference.ai/docs/get-started/system-requirements/) y la [guía de instalación](https://ragon.dreamference.ai/docs/get-started/installation/).

## Velocidades medidas

| Equipo | Velocidad de escritura | Velocidad de lectura (prompt de 32K tokens) | Fecha de medición | Método |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | unos 2190 tok/s | 2026-11-21 | [método](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [método](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [método](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 sobre AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [método](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux sobre AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [método](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

La velocidad de escritura cuenta los tokens generados por segundo. La velocidad de lectura mide la rapidez con la que el modelo procesa el prompt. Cada enlace de método describe la carga de trabajo del equipo.

## Qué puedes hacer con Ragon

- **Agente en la terminal.** Edita archivos y ejecuta comandos y tests conforme a tu configuración de sandbox y aprobaciones. El modelo admite hasta 262144 tokens de contexto; lo que recibe cada sesión depende de la configuración de tu nodo.
- **Night Shift.** Actívalo en tu nodo Linux y luego añade una tarea a la cola con `/night add`. Cada tarea local deja una rama para que la revises y la fusiones.
- **Chats e imágenes.** Un DGX Spark de 128 GB atendió diez conversaciones simultáneas en la [prueba de 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). La entrada de imágenes al modelo funciona en DGX Spark; los nodos AMD y Apple silicon admiten texto y código.
- **Tus skills.** Ragon lee las instrucciones `SKILL.md` aptas de Claude Code, Gemini CLI, OpenClaw y Hermes. `ragon skill list` muestra cuáles están disponibles.

## Dale una estrella a Ragon en GitHub

¿Quieres volver a encontrar Ragon cuando tu hardware esté listo? Abre [dreamference/ragon](https://github.com/dreamference/ragon) y selecciona **Star**.

[Ragon no envía nada](https://ragon.dreamference.ai/es/privacy/)

---

NVIDIA, DGX y DGX Spark son marcas comerciales de NVIDIA Corporation. AMD y Ryzen son marcas comerciales de Advanced Micro Devices, Inc. Apple, Mac y macOS son marcas comerciales de Apple Inc. Windows es una marca comercial de Microsoft Corporation. Ragon no tiene vínculos con ninguna de estas empresas ni cuenta con su aval.
