## Ragon 0.9.11.1

**Ragon 0.9.11.1 corrige un fallo que podía borrar un archivo durante una edición.** Todo lo demás es igual que en 0.9.11.

### Corregido

- **Una edición ya no borra el archivo.** Cuando el modelo escribía una edición que movía un archivo a su propia ruta, Ragon borraba el archivo y aun así informaba de que todo había ido bien. Ahora es una edición normal y el archivo se conserva.
- **Una edición se detiene antes de perder texto.** Si un paso de una edición fuera a reemplazar o borrar lo que otro paso escribió o todavía necesita, Ragon rechaza la edición y no cambia nada.

### Antes y después de actualizar

1. **Actualice cada equipo donde use Ragon:** ejecute `ragon update` o vuelva a ejecutar el instalador (`install.sh`, `install.ps1`).
2. **Si se borró un archivo en una sesión, abra una sesión nueva después de actualizar.** La actualización no recupera los archivos borrados.

### Problemas conocidos

- Los problemas conocidos de 0.9.11 también afectan a esta versión, excepto el archivo borrado. Consulte las [notas de 0.9.11](https://github.com/dreamference/ragon/releases/tag/v0.9.11).
