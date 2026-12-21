[🇬🇧 English](what-the-bridge-adds.md) · [🇫🇷 Français](what-the-bridge-adds.fr.md) · [🇩🇪 Deutsch](what-the-bridge-adds.de.md) · 🇪🇸 Español · [🇳🇱 Nederlands](what-the-bridge-adds.nl.md)

# El motor y el bridge de BipAgents

Desde la versión 1.3, `bipbridge` incluye el [motor propio de BipAgents en Rust](../bridge-rs/src/agent_runtime/).
El motor llama al modelo, ejecuta las herramientas y guarda la memoria y las conversaciones. El bridge conecta
las apps, envía notificaciones y te pide permiso. Una instalación nueva funciona sin Hermes.

¿Ya usas [Hermes Agent](https://github.com/NousResearch/hermes-agent), el proyecto de código abierto de Nous Research?
Elige los perfiles que compartirán memoria y conversaciones entre ambos motores. Las herramientas externas y las
rutinas se quedan en Hermes. BipAgents no copia esas rutinas ni reinicia tu pasarela. Si conectaste la versión 1.2
a tu propio Hermes, [tú decides cuándo cambiar](../installer/README.md#if-you-already-have-hermes).

## Herramientas y permisos

El motor controla el acceso a las herramientas (`tools.rs`) y aísla los comandos cuando es posible (`sandbox_exec.rs`). Junto a Hermes solo ejecuta comandos en un entorno aislado. La caja fuerte y el navegador en directo requieren aislamiento. El bridge guarda tus decisiones en `approvals_log.rs`.

## El móvil primero

- **Voz.** `live_calls.rs` lleva las llamadas Live; `textproc.rs` corta el
  markdown en frases; `tts.rs` organiza los motores (Pocket TTS en CPU, o el servidor de voz propio
  de la persona); `voices.rs` da a cada agente su voz. El texto se prepara para hablar: `numbers_fr.rs`,
  `speech_intl.rs` (inglés, español, alemán, neerlandés), `durations.rs`, `pronounce.rs`, `pronunciations.rs`.
- **Llamadas Live.** `live_brief.rs` empieza una llamada con un breve resumen de la conversación en lugar de 100k
  tokens de historial; `live_calls.rs` devuelve a la conversación lo que hizo la llamada.
- **Notificaciones.** `push.rs` (APNs, `apns.rs`; Android, `fcm.rs`) sella el nombre del agente y sus palabras para la
  clave del móvil (`push_runs/seal.rs`), con solo una línea neutra en claro: Apple, Google y el relé nunca las ven;
  `relay.rs` y el [`relay/`](../relay/) aparte reenvían los avisos de todas las instalaciones. `runs.rs` convierte en
  notificación una aprobación que nadie mira; `agent_notify.rs` lo ajusta por agente; `live_activities.rs` muestra un
  trabajo largo en la pantalla de bloqueo y la Dynamic Island.
- **Nada se pierde.** `outbox.rs` y `cronwatch.rs` guardan los mensajes de los agentes y la respuesta de cada rutina en
  una bandeja de salida (`store.rs`), con el audio listo.
- **Llegar a casa.** Por Tailscale, o `lan.rs`: una puerta HTTPS fijada en la red local cuando falla Internet.
  `device_keys.rs` da a cada dispositivo su clave; `guard.rs` cuenta las claves erróneas.

## Varios agentes por persona

- `agents_admin.rs` crea, cambia y elimina agentes desde la app; `agent_pool.rs` guarda perfiles de reserva para que un
  agente nuevo esté listo en unos 2 segundos; `souls.rs` da a cada tipo de agente su personalidad inicial; `guide.rs`
  y `guide_team.rs` proponen los primeros agentes o un equipo entero en una tarjeta; `agent_groups.rs` los ordena
  (Personal, Trabajo…).
- `browsers.rs` ejecuta el Chrome real de cada agente en su propio contenedor; `browser_mcp.rs` arranca sus
  herramientas cuando se usan; `desktop.rs`, `desktop_page.rs` y `desktop_read.rs` lo muestran en la app y dejan que
  la persona tome el control.

## Seguridad

- **Lo que sale.** `send_check.rs` y `send_guard.rs`: la web es libre, sin tarjeta que aprobar, pero una comprobación
  rápida (sin llamar al modelo) rechaza un sitio de las listas públicas de phishing y estafas, y también un número de
  tarjeta, una clave de API, una clave privada o un bloque codificado largo que saldría en un formulario o una
  dirección; el agente lo dice en una frase. `heavy_work.rs` hace que los
  agentes pregunten antes de grandes instalaciones o compilaciones en servidores compartidos; `body_limit.rs` limita
  las peticiones; `beneath.rs` mantiene el acceso a archivos de un sandbox dentro de su carpeta.
- **Pagos.** `cards.rs`, `card_pay.rs`, `card_fill.rs`: tarjetas virtuales con límite, cada pago aprobado;
  `handover.rs`: « el agente prepara, tú pagas »; `link_wallet.rs`: la cartera Link de Stripe en EE. UU. y Canadá.

## Memoria, Cuaderno, salas y familia

- `notebook/` es el Cuaderno: personas, temas, tareas, expedientes y viajes que la persona contó a sus agentes,
  ordenados y legibles; `archives/` indexa grandes montones de documentos; `message_search.rs` busca en todas las
  conversaciones.
- `rooms.rs`, `rooms_handoff.rs`, `rooms_memory.rs`, `rooms_remote.rs`: conversaciones de grupo entre agentes,
  incluido el agente de un familiar.
- `households.rs` (con `door_tls.rs`) une dos instalaciones a propósito; `family_agent.rs`, `family_news.rs`,
  `agent_shares.rs`, `meet.rs`: un agente común a la familia, noticias transmitidas solo tras aprobación, agentes
  compartidos, dos agentes que encuentran una fecha. `read_shares.rs`, `project_agent.rs`, `friends_cards.rs` (con `shared_expenses.rs`) y
  `templates.rs` (con `templates_scrub.rs`) comparten una conversación en solo lectura, el agente de una ocasión o un
  agente como plantilla.

## Conectores y tus datos

- Correo: `mailbox.rs` (cualquier buzón IMAP), `mail_scan.rs`, `mail_tidy.rs`; una dirección propia para un agente:
  `agent_email.rs`, `agent_email_smtp.rs`.
- Datos del móvil, compartidos solo con los agentes elegidos: `calendar.rs`, `caldav.rs`, `contacts.rs`,
  `reminders.rs`, `health.rs`, `phone_asks.rs`, `phone_rights.rs`.
- Importaciones: `notes_import.rs`, `whatsapp_import/`, `assistant_import.rs` (un agente traído de otro asistente).
- Servicios: `services.rs` (servidores MCP del catálogo de la app), `connections.rs` (inicio de sesión OAuth 2.1, sin
  clave que pegar), `connectors.rs` y `connectors_run.rs` (conectores que escribe un agente, ejecutados en su
  sandbox), `watchers.rs`.
- Herramientas servidas por MCP a cada agente (`agent_tools.rs`, `mcp_sessions.rs`): audio y pódcasts, `weather.rs`,
  `routes.rs`, mapas.

## Archivos, páginas y mapas

- `files.rs` guarda lo que la persona envía (menú compartir incluido) donde el sandbox del agente puede leerlo;
  `files_kept.rs` fija cuánto tiempo. `media.rs`, `sent_files.rs`, `give_file.rs`, `made_files.rs` y `cited_files.rs`
  aseguran que un archivo que el agente hace o menciona llegue de verdad a la persona.
- `pages.rs`: paneles, seguimientos y pequeñas herramientas que el agente escribe en un solo archivo HTML, bloqueados
  con una Content-Security-Policy (sin red, sin formularios) antes de mostrarse.
- `maps.rs`, `map_tiles.rs`, `map_route.rs`: mapas de OpenStreetMap a través del bridge, mapas interactivos, rutas
  reales por las calles; `favicons.rs` trae los iconos de los sitios para que no lo haga el móvil.

## Trabajo por su cuenta

- `jobs.rs`: tareas en segundo plano con un presupuesto elegido antes, los tokens mostrados después, pausa y
  reanudación; `handback.rs` devuelve el informe a la conversación de la que salió.
- `cronwatch.rs` entrega la respuesta de cada rutina en la app; `autonomous.rs` lista todo lo que los agentes hacen sin
  que se lo pidan; `storage_watch.rs` hace que los agentes pregunten qué guardar; `space_tidy.rs` borra por sí solo lo
  temporal de su espacio (borradores viejos, la carpeta de una tarea terminada, descargas viejas, cachés), nunca los
  archivos de la persona; `feature_tips.rs` muestra funciones poco a poco.

## Control de costes

- `model_route.rs` fija un proveedor en EUrouter para que funcione su caché (entrada en caché a un 17,5 % del precio,
  aproximadamente); `model_choice.rs` deja elegir un modelo por agente a quien se aloja a sí mismo.

- Cuando se agotan el crédito de la semana y las recargas, `credit.rs`
  pausa las tareas automáticas. El bridge sigue permitiendo las conversaciones.

## Instalaciones anteriores con Hermes

La comparación y los parches corresponden a la versión 1.2 con la pasarela de Hermes. El motor en Rust funciona sin estos parches.

<details>
<summary>1.2 · Hermes Agent</summary>

## De un vistazo

| Área | Hermes solo | Hermes + otros clientes | Bridge de BipAgents |
|---|---|---|---|
| Hablarle | terminal, pasarelas de chat, API Runs | una ventana de chat (app de escritorio, Telegram…) | apps para iPhone, iPad y Android, notas de voz, llamadas Live manos libres |
| Voces | ninguna | ninguna, o la de la plataforma | una voz por agente, frase a frase mientras llega la respuesta, texto preparado para hablar en 5 idiomas |
| Fuera de la app | los mensajes de la pasarela | las notificaciones de la plataforma | notificaciones cuyo texto va sellado para tu móvil, aprobaciones y preguntas desde la pantalla de bloqueo, Live Activities |
| Varios agentes | perfiles, configurados a mano | normalmente un agente a la vez | agentes creados en 2 s desde la app, cada uno con su sandbox, su navegador, sus herramientas, su voz y el idioma de su memoria |
| Navegar | una herramienta de navegador | igual | el Chrome real de cada agente, visto en directo y tomado desde el móvil |
| Seguridad | aprobaciones, `approvals.deny`, sandbox docker | igual | aprobaciones siempre pedidas y dichas con claridad, sandboxes sin tus carpetas, sitios peligrosos conocidos y fugas de secretos bloqueados, agentes entre sí limitados, caja fuerte de solo escritura, freno de bucles |
| Memoria | archivos de memoria, habilidades | igual | un Cuaderno legible, editor de memoria, memoria común, conversaciones de grupo, agentes de la familia |
| Tus datos | lo que alcanzan las herramientas | igual | buzones, calendarios, contactos, recordatorios, salud, importación de notas y WhatsApp, conectores con OAuth |
| Resultados | texto y archivos | texto y archivos | páginas bloqueadas sin conexión, mapas, pódcasts, archivos entregados dondequiera que el agente los escribiera |
| Trabajo por su cuenta | tareas cron | igual | tareas en segundo plano con presupuesto, vigilantes, la respuesta de cada rutina en la app, una lista de todo lo que funciona solo |
| Coste | lo que cueste el modelo | igual | dieta de tokens, proveedor fijo para la caché, consumo por llamada, crédito, presupuestos, reposo |
| Instalar y conservar | instalación y luego configuración a mano | igual | un comando, actualizaciones, copias de seguridad, restauraciones, mudanzas entre servidores |
| Oferta alojada | — | — | un espacio por persona en los servidores de Kerfy Studio: su certificado, una puerta en el puerto 443, crédito y copias |

## Instalación, copias y mudanzas

- El instalador ([`installer/`](../installer/)) monta Hermes, el bridge, las voces y los sandboxes con un comando y
  los actualiza. `place_backup.rs` expone las copias de seguridad y su clave; `place_import.rs` trae tu propio Hermes;
  `place_move.rs` muda un espacio a otro servidor; `ssh_keys.rs` mantiene cerrados a SSH los espacios de la oferta.
- `space.rs`: el almacenamiento del espacio cifrado en reposo (desactivado por defecto).

## La oferta todo incluido

En los servidores de Kerfy Studio cada persona tiene un **espacio**: su propia cuenta, su Hermes y su bridge.
`cloud_setup.rs` monta un espacio nuevo a partir de un servidor preparado; `place_cert.rs` le consigue un certificado
real de Let's Encrypt bajo `<label>.p.bipagents.com`; `proxy_header.rs` permite que cada espacio responda en el puerto
443 detrás de un router SNI (muchas redes bloquean otros puertos); `credit.rs` y `beta_measures.rs` hablan con el
guichet, el servicio de cuentas y facturación de Kerfy Studio (un repositorio privado, fuera de este).

## Los parches de Hermes que llevamos

Algunos cambios que necesitan las apps aún no están en Hermes. Están en
[`hermes/patches/`](../hermes/patches/README.md), sobre la versión estable fijada (`BASE`: v0.23.6), y el instalador
los aplica.

| Parche | Por qué |
|---|---|
| 0005 la caja fuerte rellena tras reiniciar el navegador | los inicios de sesión siguen funcionando después de cerrar el navegador del agente |
| 0007 `browser.vault_only` | los agentes con su propio navegador visible conservan la caja fuerte sin el navegador de Hermes |
| 0008 zona horaria en el terminal, seguida sin reiniciar | `date` y los scripts dan la hora de la persona; una nueva zona horaria se aplica enseguida |
| 0009 búsqueda de herramientas `!nombre`, categorías de habilidades compactas | la dieta de tokens: algunas herramientas directas, las habilidades raras solo por su nombre |
| 0010 respuestas vacías | las llamadas a herramientas que un modelo escribe como texto se vuelven llamadas reales; los reintentos cambian la petición |
| 0011 títulos con GLM | GLM responde vacío a las llamadas sin razonamiento, así que los títulos piden razonamiento « low » |
| 0013 resultados MCP: contraseñas de la caja fuerte borradas | una contraseña nunca vuelve al modelo por el resultado de una herramienta |
| 0015 ancla temporal | la hora actual viaja con cada mensaje |
| 0016 un solo `message_agent`, el del bridge | todo mensaje entre agentes pasa por los controles del bridge |
| 0017 elementos de dirección | las direcciones de la caja fuerte llevan nombre, teléfono y correo |
| 0018 turnos de invitados | el turno de un familiar solo tiene las herramientas del invitado y ningún USER.md |
| 0020 consumo por llamada en la API Runs | el coste real de cada llamada al modelo, para los presupuestos |
| 0021 la conversación principal sigue siendo la de la app | la conversación principal de cada agente conserva la respuesta en directo y su historial |
| 0022 herramientas en un orden fijo | agentes y rutinas comparten la caché de prompt del proveedor |
| 0023 un prompt de sistema estable entre conversaciones | la caché de prompt sirve de una conversación a la siguiente |
| 0024 herramientas cerradas durante un turno | en una llamada Live el agente habla en vez de crear archivos o empezar un trabajo largo |
| 0025 dos puntos a mitad de frase ya no frenan la respuesta | las respuestas en francés llegan palabra a palabra |
| 0026 `todo.updated` en la API Runs | la app muestra la lista de tareas del agente mientras trabaja |
| 0027 un turno rechazado por el filtro de seguridad ya no bloquea su conversación | el siguiente mensaje recibe respuesta tras un rechazo |

**Cómo los llevamos upstream.** La serie es una rama git sobre Hermes, exportada con `scripts/hermes-patches.sh`
(`branch`, `export`, `check`): un commit por parche, nombres estables, los mismos bytes cada vez. Pasar a un Hermes
más reciente es un rebase de esa rama y una nueva `BASE`. Un parche desaparece en cuanto Hermes hace lo mismo: 0001
(clarify en la API Runs) y 0004 (imágenes guardadas para preguntas posteriores) se fueron cuando v0.22.5 trajo los
suyos; 0006 y 0019 se fueron con v0.23.1, porque el bridge lleva él mismo los mensajes entre agentes y las rutinas.
0005 está propuesto upstream (NousResearch/hermes-agent#136660), y la corrección del cambio de hora también (#146444);
los parches pequeños y generales (0027, 0025, 0020, 0026, 0011, 0017, el `!nombre` de 0009, 0013) son los siguientes
candidatos. Detalle de
cada parche: [`hermes/patches/README.md`](../hermes/patches/README.md).

</details>
