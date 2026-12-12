# Open Console: visión, arquitectura y roadmap

12 de diciembre de 2026 · Nicolas · Documento original: https://claude.ai/artifact/DkFw8RYkmwEMVx92oS4PNs

## Visión

Open Console convierte un PC Linux en una consola doméstica: una sola interfaz de TV, controlable con mando, que lanza todos los juegos (Steam, Epic/GOG, emuladores) con el perfil de quien juega, y que sirve sesiones aisladas a otras pantallas de la casa sin tocar el escritorio del dueño.

**Decisión del 12 de diciembre de 2026:** Open Console se construye como un fork de [Polaris](https://github.com/papi-ux/polaris). Cada mejora (multisesión, modo consola local) se propone upstream con PRs pequeños, y lo que el mantenedor no acepte queda en el fork para uso propio. Las secciones Arquitectura y Stack describen el plan propio original, que queda como plan B.

La recomendación central es no construir un servidor de streaming ni un compositor propio. Open Console es un **orquestador + frontend**: reutiliza gamescope, Sunshine (o Moonshine/Wolf) y Podman, como ya lo hace podstage, y aporta lo que falta: biblioteca unificada, perfiles, gestor de sesiones múltiples y el cambio escritorio ↔ consola.

**Principios**

- **Orquestar, no reimplementar.** Cada pieza difícil (encoder, compositor, protocolo Moonlight) ya existe y está mantenida; Open Console las coordina.
- **Un perfil = un sandbox.** Cuentas, partidas, configuración y prefijos de Proton viven dentro del perfil; la biblioteca de juegos se comparte en solo lectura.
- **El escritorio es sagrado.** Una sesión remota nunca toma la pantalla, el audio ni la entrada del escritorio; solo comparte CPU, GPU y disco.
- **Mando primero.** Todo lo que se hace en modo consola se puede hacer con un control, sin teclado.
- **Personal primero, open source después.** Se diseña para el PC de Nicolas, pero con configuración declarativa y sin rutas fijas, para poder publicarlo sin reescribir.

## Requisitos

Estos son los requisitos confirmados por Nicolas el 12 de diciembre de 2026, y los supuestos que todavía hay que validar.

| # | Requisito | Estado |
| --- | --- | --- |
| R1 | Corre en Linux (el PC de Nicolas); luego se publica como open source | Confirmado |
| R2 | Biblioteca unificada: Steam, Epic/GOG, emuladores y juegos sueltos | Confirmado |
| R3 | Perfiles por jugador; cada uno inicia sesión con su propia cuenta de Steam y no comparte partidas | Confirmado |
| R4 | Si dos perfiles están en la misma Steam Family, el juego instalado una vez sirve para ambos | Confirmado como deseo; viabilidad parcial (ver Riesgos) |
| R5 | Modo escritorio y modo consola, con un botón para cambiar, como Steam Big Picture | Confirmado |
| R6 | Modo local: se juega desde la app en el monitor del PC | Confirmado |
| R7 | Modo remoto: servidor siempre activo, clientes Moonlight (TV, celular) obtienen una sesión aislada de video, audio y control | Confirmado |
| R8 | Varias sesiones simultáneas, tantas como permita el hardware | Confirmado |
| S1 | GPU NVIDIA RTX 4060 (8 GB de VRAM) | Confirmado |
| S2 | Distro CachyOS (basada en Arch, no inmutable) | Confirmado |
| S3 | Red doméstica de confianza; no se expone a internet | Supuesto |

## Estado del arte

Casi todas las piezas existen y son open source; ninguna junta biblioteca unificada, perfiles con cuentas separadas y varias sesiones aisladas a la vez. Ese hueco es Open Console.

| Proyecto | Qué resuelve | Qué le falta para Open Console | Uso propuesto |
| --- | --- | --- | --- |
| [podstage](https://github.com/NicolasMunozC/podstage) (fork de [slooock-dev](https://github.com/slooock-dev/podstage)) | Steam Big Picture sin cabeza en Podman rootless; biblioteca compartida por OverlayFS en solo lectura; login, partidas y prefijos por sandbox; entrada en un seat dedicado, PipeWire privado; NVENC vía CDI. Python 3.11 | Una sola sesión a la vez por diseño; solo Steam; Sunshine fija la resolución al primer cliente | Base del motor de sesiones: reutilizar su modelo de sandbox y runtime |
| [gamescope](https://wiki.archlinux.org/title/Gamescope) | Microcompositor de Valve; base de la sesión de Steam Deck; resolución virtual, HDR, VRR | Nada: es una pieza | Compositor de cada sesión, local y remota |
| [gamescope-session](https://github.com/ChimeraOS/gamescope-session) (ChimeraOS) | Sesión de login tipo Deck y vuelta al escritorio | Lanza Steam, no un frontend propio | Modelo para el modo consola local |
| [Sunshine](https://github.com/LizardByte/Sunshine) | Servidor Moonlight maduro, NVENC/VAAPI | Una instancia = un cliente; no crea sesiones aisladas solo | Servidor por sesión (una instancia por sandbox) |
| [Moonshine](https://github.com/hgaiser/moonshine) | Servidor Moonlight en Rust, compositor propio por stream, encode Vulkan Video | Dos clientes a la vez no soportado (FAQ) | Backend alternativo, ya integrado en podstage |
| [Wolf](https://games-on-whales.github.io/wolf/stable) (Games on Whales) | Varios usuarios Moonlight en un mismo host; escritorio virtual por cliente; juegos en contenedores. MIT | Docker-first, su propio modelo de apps; sin biblioteca ni perfiles de Steam | Plan B si el multisesión propio se complica |
| [Polaris](https://github.com/papi-ux/polaris) | Host derivado de Apollo/Sunshine para Linux: sesiones privadas, Gamescope Stream, importa Steam, Heroic, Lutris y ROMs; «Spaces» por jugador (experimental). GPL-3.0 | Muy cercano a la idea; madurez del multisesión por verificar | Estudiar a fondo antes de escribir código: puede ser base o competencia |
| [Heroic](https://heroicgameslauncher.com) / Lutris / [legendary](https://github.com/derrod/legendary) | Epic y GOG en Linux, Wine/Proton | Interfaz de escritorio | Fuente de biblioteca (legendary CLI por perfil) |
| ES-DE / RetroArch | Frontend y núcleos de emulación | Sin perfiles ni streaming | Fuente de biblioteca de emuladores |

**Límite de NVENC.** El límite de «máximo 2» ya no existe: NVIDIA lo subió a 3, luego a 5 y desde 2024 a 8 sesiones simultáneas en GeForce ([Tom's Hardware](https://www.tomshardware.com/news/nvidia-increases-concurrent-nvenc-sessions-on-consumer-gpus), [hilo de Emby](https://emby.media/community/topic/131781-nvidia-geforce-gpus-now-support-up-to-8-concurrent-encoding-sessions), que menciona 12 en drivers recientes). El límite real será la GPU renderizando 2 o 3 juegos a la vez, no el encoder.

**Steam Families.** Hasta 6 miembros; cada uno juega con su cuenta, sus partidas y logros; pueden jugar juegos distintos al mismo tiempo, pero el mismo juego a la vez requiere tantas copias como jugadores. Si una cuenta es baneada por trampas, la familia también sufre ([PC Gamer](https://www.pcgamer.com/games/valve-is-improving-how-steam-family-sharing-worksbut-if-your-brother-gets-banned-for-cheating-now-so-do-you)). Para Open Console esto significa: la biblioteca instalada se comparte, el perfil no, y el mismo juego en dos sesiones solo funciona con dos copias.

## Polaris frente a Open Console

Polaris cubre la mayor parte de la idea. Los varios jugadores simultáneos ya están en su código, aunque bloqueados en uno por defecto, y lo único que no tiene es el modo consola local en el PC. La recomendación es contribuir a Polaris en lugar de forkearlo, y construir Open Console como el frontend de consola local que se apoya en él.

| Requisito | Polaris (v1.5.0, diciembre 2026) | Estado |
| --- | --- | --- |
| Sesión remota aislada que no toca el escritorio | «Private Stream» y Gamescope Stream; funciona sin monitor | Cubierto |
| Perfiles con su propia cuenta de Steam | «Spaces»: cada Space tiene su login, partidas y ajustes, en un contenedor Docker con Steam, Heroic o Lutris | Cubierto |
| Varios jugadores a la vez, cada uno en su Space | El código ya admite varios Spaces por GPU; la configuración inicial fija 1 hasta validar el presupuesto de GPU. Dos Spaces a 1080p60 en simultáneo ya se probaron en NVIDIA (septiembre 2026) | **En desarrollo upstream** |
| Biblioteca unificada (Steam, Epic, GOG, ROMs) | Importa Steam, Heroic, Lutris y carpetas de ROMs con emulador; Epic aún no funciona dentro de Spaces | Mayormente cubierto |
| Modo consola local en el monitor del PC, con botón escritorio ⇄ consola | No es su objetivo: es un host de streaming; la interfaz para jugar es el cliente Nova y la del host es Mission Control (web de administración) | **No cubierto** |
| Clientes Moonlight en la TV | Compatible con Moonlight; elegir Space requiere Nova (Android; Linux y Steam Deck en beta) | Parcial |
| NVIDIA | Es la GPU más probada; AMD e Intel en Spaces sin probar | Cubierto |
| Requisitos del host | Docker con root (no rootless, no Podman), usuario con UID 1000 | Diferente a podstage |

**Madurez.** GPL-3.0, 428 estrellas, 21 forks, unos 2.380 commits y releases casi semanales; parece mantenido por una sola persona (papi-ux), que acepta fixes, docs, packaging y pruebas en hardware real ([repo](https://github.com/papi-ux/polaris), [guía de Spaces](https://papi-ux.com/docs/spaces/), [notas de v1.5.0](https://newreleases.io/project/github/papi-ux/polaris/release/v1.5.0)).

**Por qué no forkear.** Un proyecto que cambia cada semana, con un solo mantenedor, se aleja de un fork en pocas semanas, y Nicolas quedaría manteniendo solo un servidor de streaming completo. Contribuir mantiene a Open Console encima de algo que otros también arreglan.

**Camino propuesto**

1. Instalar Polaris en el PC de Nicolas y probar Spaces con su GPU (reemplaza el spike de fase 0 con podstage).
2. Abrir una discusión en el repo de Polaris: cuándo piensan subir el límite de Spaces simultáneos, y si la API HTTP es estable para que otra app lance juegos y Spaces.
3. Si la respuesta es sí: Open Console contribuye el multisesión a Polaris y se reduce al frontend de consola local (modo escritorio ⇄ consola, selector de perfil, lanzamiento local).
4. Si es no: Open Console sigue el plan propio de este documento, usando Polaris como referencia.

**Lo que muestra el código** (revisado el 12 de diciembre de 2026, commit del 3 de diciembre)

- Es grande: unas 260.000 líneas de C++ (servidor derivado de Sunshine/Apollo), más un worker en Go para los Spaces; el multisesión ocupa unas 28.000 líneas.
- El límite de un Space no es una limitación de arquitectura. El planificador (`src/multiseat_runtime.cpp`) reparte "slots" por GPU con `max_seats` y `max_encoder_sessions`; el asistente de configuración escribe `max_seats: 1` (`src/platform/linux/spaces_activation.cpp`), y una configuración hecha a mano puede subirlo.
- Su investigación interna ([preview status](https://github.com/papi-ux/polaris/blob/main/docs/research/container-multiseat-preview-status.md)) registra dos Spaces jugando a la vez, 15 minutos a 1080p60, con problemas de audio por Wi-Fi aún abiertos. O sea: el mantenedor ya va hacia el multisesión.
- El juego se cierra al desconectarse el cliente; no hay sesión suspendida.
- Ya expone una API HTTP (la que usan Mission Control y Nova), que un frontend externo podría usar.

**Licencia.** Polaris es GPL-3.0, igual que Sunshine y Apollo, de donde deriva. Se puede forkear, modificar, renombrar y usar sin pedir permiso. Si se distribuye el fork, debe seguir siendo GPL-3.0, publicar su código fuente y conservar los avisos de copyright. Para uso personal sin distribuir no hay obligaciones. Conviene cambiar el nombre y el logo para no confundirse con Polaris. Una app separada que solo habla con Polaris por su API HTTP puede tener su propia licencia (esto no es asesoría legal).

**Conclusión sobre el fork.** No hace falta forkear para tener multisesión, porque ya se está construyendo upstream. Lo que Polaris no tiene es el modo consola local, y eso encaja mejor como app aparte. Forkear un proyecto de 260.000 líneas que cambia cada semana solo tiene sentido si el mantenedor rechaza algo esencial; incluso entonces, el fork sería sobre todo de la parte de Spaces.

## Arquitectura

Un daemon siempre activo (`ocd`) es el centro: conoce la biblioteca y los perfiles, y crea una sesión aislada por jugador. El frontend y los clientes Moonlight solo hablan con él o con su propia sesión.

```text
Un daemon orquesta sesiones aisladas que solo comparten el hardware

[Frontend: modo escritorio <-> modo consola]      [Clientes Moonlight: TV, celular, Deck]
                 |                                         :  (stream directo al Sunshine de su sesión)
                 v                                         :
[Servicio siempre activo: API local | Perfiles | Biblioteca unificada | Gestor de sesiones]
                                     |                     :
        +----------------------------+---------------------+---------------+
        v                            v                                     v
[Sesión local]               [Sesión remota 1]                    [Sesión remota 2]
 Perfil: Nicolas              Perfil B, su cuenta de Steam         Perfil C, su cuenta de Steam
 gamescope en el monitor      gamescope headless                   gamescope headless
 Lanzada desde modo consola   Sunshine + PipeWire privado          Sunshine + PipeWire privado
 Sin streaming                Seat de mandos propio                Seat de mandos propio
        |                            |                                     |
[Lo único compartido: GPU (render y NVENC), CPU, juegos en solo lectura vía OverlayFS]
```

Las líneas punteadas son el video y los mandos de cada cliente Moonlight, que van directo al Sunshine de su sesión; el daemon solo crea, vigila y cierra sesiones.

**Componentes**

- **Frontend.** Una sola app con dos vistas: escritorio (ventana, ratón, administración) y consola (pantalla completa, mando). El botón «Modo consola» abre una sesión gamescope a pantalla completa con la vista consola, igual que Big Picture.
- **Biblioteca unificada.** Un índice de juegos con fuente (Steam, Epic, GOG, ROM, ejecutable), cómo lanzarlo y metadatos. Cada perfil ve los juegos que su cuenta posee o que su familia comparte.
- **Perfiles.** Un perfil es un directorio con su `HOME` de sandbox: login de Steam, config de legendary, partidas de RetroArch, prefijos de Proton. Se elige al encender la consola o al conectar un cliente.
- **Gestor de sesiones.** Crea un contenedor Podman por sesión con gamescope, Steam (o el launcher que toque), y para las remotas su Sunshine, su PipeWire y su seat de entrada; asigna puertos y respeta el límite de sesiones.

**Ciclo de una sesión remota**

1. El cliente Moonlight empareja una vez con el «servidor de la casa».
2. Al conectarse, ve el selector de perfil (la vista consola corriendo dentro de la sesión).
3. El daemon levanta el sandbox de ese perfil y lanza el juego elegido dentro.
4. Al desconectarse, la sesión queda suspendida un tiempo configurable y luego se cierra.

**Pregunta de diseño abierta:** Moonlight conecta a un host y puerto. Con varias sesiones hay dos caminos: un Sunshine «portero» que muestra el selector y redirige, o una entrada por perfil en Moonlight (un host por puerto). El segundo es más simple y es el que propongo para empezar.

## Stack recomendado

Recomiendo Rust para el daemon y Tauri + una UI web para el frontend, con Podman y los servidores existentes debajo. Python sería más rápido de arrancar (y reutiliza podstage tal cual), pero un daemon que corre siempre y gestiona procesos, dispositivos y varias sesiones se beneficia de la robustez de Rust.

| Capa | Elección | Alternativa | Por qué |
| --- | --- | --- | --- |
| Daemon (`ocd`) | Rust + tokio, servicio systemd de usuario | Python 3.11 (como podstage) | Proceso siempre activo; control fino de procesos, cgroups y D-Bus |
| API local | JSON sobre socket Unix + WebSocket para eventos | gRPC | Simple de consumir desde la UI y desde scripts o agentes |
| Frontend consola | Tauri 2 + Svelte o React, navegación por mando (Gamepad API) | Godot; Qt/QML | Una sola UI para modo escritorio y modo consola; fácil de temar |
| Contenedores | Podman rootless, una imagen «runtime» por backend | Bubblewrap / systemd-nspawn | Ya probado en podstage; NVIDIA vía CDI |
| Compositor por sesión | gamescope (headless en remoto, embebido en local) | labwc + gamescope (como podstage hoy) | Es lo que usa Steam Deck |
| Streaming | Sunshine, una instancia por sesión, en puertos distintos | Moonshine; Wolf como plan B | Maduro y compatible con cualquier Moonlight |
| Audio | PipeWire privado por sesión | — | Aislamiento sin tocar el audio del escritorio |
| Entrada | uinput + reglas udev por seat (seat-shim de podstage) | inputplumber | Los mandos de la TV nunca llegan al escritorio |
| Biblioteca | Parsers propios: Steam (`libraryfolders.vdf`, appmanifest), legendary/Heroic, carpetas de ROMs + reglas de emulador | Importar desde Lutris | Lectura local, sin APIs de terceros |
| Metadatos y portadas | SteamGridDB (opcional, con API key) y caché local | IGDB | Estética de consola |
| Configuración | TOML en `~/.config/open-console/`, estado en SQLite | — | Declarativo y fácil de publicar |
| Empaquetado | Flatpak para la UI + paquete o contenedor para el daemon | AUR / RPM | Bazzite es inmutable; Flatpak y Podman encajan |

## Riesgos y decisiones abiertas

El riesgo mayor es correr varias instancias de Steam a la vez sobre la misma biblioteca; hay que probarlo en la fase 0 antes de diseñar nada encima.

**Riesgos técnicos**

| Riesgo | Impacto | Mitigación |
| --- | --- | --- |
| Dos Steam simultáneos con distintas cuentas sobre la misma biblioteca (podstage hoy cierra el Steam del escritorio por defecto) | Alto: sin esto no hay multisesión de Steam | Spike en fase 0: dos sandboxes OverlayFS, dos logins, dos juegos distintos al mismo tiempo |
| Steam Families: el mismo juego en dos sesiones necesita dos copias; el dueño tiene prioridad sobre su copia | Medio: dos personas no pueden jugar el mismo juego con una sola compra | Mostrarlo en la UI («copia en uso») en vez de fallar en silencio |
| Anti-cheat (EAC, BattlEye) en contenedores y bajo Proton | Medio: algunos juegos online no corren en sandbox | Lista de compatibilidad; opción de lanzar fuera de sandbox solo en modo local |
| Recursos: 2 o 3 juegos renderizando en una sola GPU | Alto con una RTX 4060: 8 GB de VRAM puede no alcanzar para dos juegos modernos a la vez, aunque NVENC no sea el límite | Límite configurable de sesiones y prioridad para la sesión local |
| NVIDIA + gamescope headless y CDI en drivers nuevos | Medio | Fijar versiones probadas; `doctor` que valide el sistema |
| Mandos que se «filtran» entre sesiones | Medio | Un seat por sesión y reglas udev, como en podstage |
| Epic y emuladores no tienen «cuenta por perfil» nativa | Bajo | Un directorio de configuración y de partidas por perfil (legendary, RetroArch) |
| Seguridad: el sandbox no es una frontera de seguridad y el emparejamiento de Moonshine no tiene autenticación | Bajo en casa; alto al publicar | Documentarlo; usar Sunshine con PIN por defecto |

**Decisiones que necesito de Nicolas**

- [ ] GPU y distro: confirmado, RTX 4060 en CachyOS
- [ ] Base del proyecto: decidido el 12 de diciembre, fork de Polaris con PRs upstream
- [ ] Lenguaje: lo define Polaris (C++ en el servidor, Go en el worker de Spaces, Vue en la interfaz)
- [ ] Publicar la discusión para el mantenedor (borrador en la sección Plan con fork de Polaris)
- [ ] ¿La sesión local también corre en sandbox con su perfil, o con tu Steam del escritorio?
- [ ] Nombre definitivo y licencia (MIT, como podstage, o GPL-3.0)

## Plan con fork de Polaris

El fork reutiliza todo lo que Polaris ya resuelve (streaming, Spaces, biblioteca) y concentra el trabajo en dos cosas: subir el límite de Spaces simultáneos y agregar el modo consola local.

**Setup del fork**

1. Instalar primero el release oficial para Arch (`Polaris-arch-x86_64.pkg.tar.zst` con `pacman -U`, la ruta que Polaris recomienda para CachyOS) y probar Spaces con la RTX 4060. Es la línea base para comparar.
2. Fork hecho por Nicolas y clonado en `projects/polaris`, con `upstream` apuntando a `papi-ux/polaris`.
3. Compilar directo en CachyOS: dependencias del bloque Arch/CachyOS de [building.md](https://github.com/papi-ux/polaris/blob/main/docs/building.md), luego `cmake -B build -DCMAKE_BUILD_TYPE=Release -DPOLARIS_ENABLE_CUDA=ON` y `cmake --build build -j$(nproc)`. Para instalar, generar el paquete Arch local que trae el repo (`-DPOLARIS_CONFIGURE_PKGBUILD=ON`), así `pacman` reemplaza y revierte limpio entre el release oficial y el build propio.
4. Activar el CI de GitHub Actions que ya trae el repo en el fork.

**Ramas**

| Rama | Para qué | Base |
| --- | --- | --- |
| `main` | Espejo exacto de upstream; nunca se commitea directo | `upstream/main` |
| `feat/<tema>` | Un cambio pequeño por rama, cada una es un PR candidato upstream | `upstream/main` |
| `open-console` | Lo que usa Nicolas: `main` + todas las features, incluidas las rechazadas | `main` |

**Sincronización con upstream.** Una vez por semana (Polaris publica casi cada semana): actualizar `main` desde upstream, rebasar cada `feat/*` abierta y reconstruir `open-console` mergeando `main` y las features. Cuanto menos código propio haya fuera de upstream, más barato es esto; por eso cada feature va primero como PR.

**Reglas del mantenedor** ([CONTRIBUTING](https://github.com/papi-ux/polaris/blob/main/.github/CONTRIBUTING.md)): PRs chicos y enfocados con el impacto para el usuario explicado, probar en hardware las rutas afectadas, se acepta código asistido por IA si se revisa y se prueba, se hace squash al mergear, los cambios en autenticación o privilegios se marcan aparte, y las preguntas van primero en Discussions.

**Borrador de la discusión para el mantenedor** (en inglés, para abrir en [Discussions](https://github.com/papi-ux/polaris/discussions)):

```markdown
Title: Interest in simultaneous Spaces and a local console mode?

Hi! I've been running a podstage-style setup (headless Steam per player, streamed to Moonlight) and Polaris Spaces is very close to what I want: a home "console" PC where each family member has their own Steam account and plays on a different screen at the same time.

I read the multiseat research notes and saw that the runtime already schedules seats per GPU (max_seats / max_encoder_sessions), that the setup wizard writes max_seats: 1, and that two simultaneous Spaces were tested in September. I'd like to help in two areas and wanted to check direction before sending PRs:

1. Simultaneous Spaces: what validation would you want before the seat budget can be raised from Mission Control (per-GPU checks, NVENC session count, a warning when the GPU is saturated)? I can test on my NVIDIA host (RTX 4060, 8 GB) on CachyOS.
2. Local console mode: a fullscreen, controller-first view on the host's own monitor (in a local gamescope session) to pick a Space and launch games, with a button to switch between desktop and console, similar to Big Picture. Would that fit Polaris, or would you rather keep it as a separate app using the HTTP API?

Happy to keep PRs small and follow CONTRIBUTING. Thanks for the project!
```

## Roadmap

Cinco fases sobre el fork de Polaris, cada una cerrada por un criterio que Nicolas puede probar en su PC; las fases 1 y 2 terminan en un PR upstream.

| Fase | Entregables | Criterio de salida |
| --- | --- | --- |
| 0. Fork y línea base | Release oficial y Spaces probados en tu PC; fork, build local, CI, discusión upstream | Tu build corre igual que el release oficial |
| 1. Multisesión | Presupuesto de Spaces editable y validado por GPU y NVENC; PR upstream | Dos Spaces remotos una hora sin cortes |
| 2. Modo consola local | Vista consola con mando en gamescope local; botón escritorio a consola; PR upstream | Eliges Space y juego solo con el mando |
| 3. Local y remoto juntos | Space local en el monitor junto a remotos; prioridad de GPU para la sesión local | Local y dos remotas a la vez, estables |
| 4. Extras y paquete | Epic dentro de Spaces, sesión que sobrevive a desconexión; paquete propio del fork | Lo no aceptado se instala desde el fork |

La multisesión va primero porque upstream ya tiene casi todo el código y es el cambio más pequeño y con más probabilidad de aceptarse. El modo consola local es código nuevo (una vista Vue para mando y su sesión gamescope en el monitor); si el mantenedor prefiere no tenerlo en Polaris, vive en la rama `open-console` o como app aparte sobre su API.

## Documentación para agentes

Antes de la primera línea de código, el repositorio debe tener estos documentos; cada agente recibe una fase o un ADR como tarea, con criterios de aceptación verificables.

| Archivo | Contenido | Cuándo |
| --- | --- | --- |
| `README.md` | Qué es, estado, cómo probarlo | Fase 0 |
| `docs/VISION.md` | Visión, principios y no-objetivos (este documento, resumido) | Fase 0 |
| `docs/ARCHITECTURE.md` | Componentes, ciclo de vida de una sesión, modelo de aislamiento, diagrama | Fase 0 |
| `docs/adr/0001-...md` | Decisiones: lenguaje, backend de streaming, relación con podstage, licencia | Fase 0 y cada decisión nueva |
| `docs/PROFILES.md` | Modelo de perfil: qué se aísla, qué se comparte, estructura en disco | Fase 1 |
| `docs/API.md` | Contrato del daemon: endpoints y eventos | Fase 1 |
| `docs/LIBRARY.md` | Formato de cada fuente (Steam, Epic, ROMs) y modelo de juego unificado | Fase 2 |
| `docs/HARDWARE.md` | GPUs y distros probadas, límites conocidos | Fase 0, se actualiza |
| `CLAUDE.md` / `AGENTS.md` | Reglas para agentes: cómo compilar, probar, convenciones, qué no tocar | Fase 0 |
| `ROADMAP.md` | Fases con criterios de salida, enlazadas a issues | Fase 0 |

**Forma de trabajar con agentes**

1. Un issue de GitHub por entregable, con criterio de aceptación y la fase.
2. Un agente por issue, en su propia rama y PR; las pruebas de integración con GPU las corre Nicolas en su PC.
3. Los spikes de la fase 0 producen un informe en `docs/spikes/` y un ADR, no código de producción.
4. `ocd doctor` crece en cada fase y es la prueba de humo que valida el hardware.
