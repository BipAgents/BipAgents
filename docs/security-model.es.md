[English](security-model.md) · [Français](security-model.fr.md) · [Deutsch](security-model.de.md) · Español

# Cifrado en la oferta Todo incluido

A partir de la versión 1.3.1, Kerfy Studio debe activar expresamente el cifrado de la carpeta de datos y la
protección de la caja fuerte para los servidores nuevos. Los servidores
existentes se actualizan por grupos. Cada protección empieza a funcionar cuando termina su activación
correctamente. Si instalaste BipAgents por tu cuenta, se conserva tu configuración.

## Qué queda protegido

La carpeta cifrada contiene tus conversaciones, archivos, perfiles de navegador y los volúmenes de datos de
los agentes que gestiona BipAgents. Tras la migración, una copia del disco o una imagen guardada por el
proveedor de alojamiento no basta para abrir la carpeta cifrada. Las copias de seguridad se cifran por separado
antes de salir de tu servidor. Una copia robada sigue siendo ilegible sin su propia clave.

La caja fuerte, las contraseñas de tus buzones y las conexiones a otros servicios tienen una protección
adicional. Una parte de la clave permanece en tu servidor. El servicio de claves de Kerfy Studio guarda la otra
en Scaleway, en Ámsterdam. Ninguna de las partes basta por sí sola.

## Qué ocurre al reiniciar

Tu servidor solicita automáticamente la parte de la clave que necesita. Tu teléfono puede estar apagado.
El servicio comprueba la solicitud. Si detecta un arranque en modo de rescate, bloquea la entrega.
Mientras la carpeta de datos esté cerrada, tu servidor espera. Si solo queda cerrada la caja fuerte,
puedes seguir usando las demás funciones.

## Límites

Quien controle el servidor en funcionamiento puede leer los datos abiertos. Kerfy Studio gestiona ambos
servicios y técnicamente podría reunir las dos partes de la clave. Intentamos sobrescribir los originales
antes de borrarlos. Pueden quedar rastros legibles, sobre todo en discos SSD. Las imágenes anteriores del
disco quedan fuera de esta protección. Las copias de seguridad
anteriores pueden contener las claves que abrían la caja fuerte en aquel momento.

Consulta la [política de privacidad](legal/privacy.es.md).
