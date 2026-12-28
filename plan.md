# Open Console: visión, arquitectura y roadmap

Diciembre de 2026 · Nicolas

## Visión

Open Console convierte un PC Linux en una consola doméstica propia. Una app de escritorio arranca con el PC, habilita un servicio en red y deja que clientes Moonlight (o compatibles) usen el PC como consola. Reemplaza a Steam Big Picture: tiene su propio launcher, sus propios perfiles y lanza juegos de varias plataformas, cada perfil con sus cuentas y sus partidas.

Cada perfil corre en su propio espacio aislado: imagen, audio y mandos no se cruzan con otras sesiones ni con el escritorio. Pueden convivir varias consolas a la vez en el mismo PC; el límite lo ponen los recursos del hardware.

**Decisión de diciembre de 2026:** Open Console es un sistema propio. Polaris se probó y la fricción para adoptarlo fue demasiado alta. Polaris y podstage quedan como **referencias**: no se clonan ni se copia su código; se estudia cómo resuelven cada problema y por qué.

**Escenario objetivo**

Tres sesiones al mismo tiempo, sin enredarse:

1. Un familiar juega desde la TV del comedor (Moonlight) con su perfil.
2. Nicolas juega desde su celular (Moonlight) con su propio perfil.
3. Otra persona juega en el monitor del PC, en modo consola local, con los periféricos del PC.

Mientras tanto, el escritorio sigue funcionando sin interrupciones.

**Principios**

- **Orquestar, no reimplementar.** Encoder, compositor y protocolo Moonlight ya existen y están mantenidos (labwc, gamescope, Sunshine); Open Console los coordina.
- **Un perfil = un espacio aislado.** Cuentas, partidas, configuración y prefijos de Proton viven en el perfil; la biblioteca de juegos se comparte en solo lectura.
- **El escritorio es sagrado.** Ninguna sesión toma la pantalla, el audio ni la entrada del escritorio; solo comparten CPU, GPU y disco.
- **Mando primero.** Todo lo que se hace en modo consola se hace con un control, sin teclado.
- **Mi PC primero, otros sistemas después.** Se desarrolla y prueba en el hardware de Nicolas; configuración declarativa y sin rutas fijas para poder adaptarlo y publicarlo luego.

## Requisitos

| # | Requisito | Estado |
| --- | --- | --- |
| R1 | App de escritorio que se inicia con el PC y habilita automáticamente el servicio en red | Confirmado |
| R2 | Clientes Moonlight (o compatibles) se conectan y usan el PC como consola | Confirmado |
| R3 | Reemplaza a Steam Big Picture con un launcher propio en visual de consola | Confirmado |
| R4 | Biblioteca unificada de varias plataformas (Steam, Epic/GOG, emuladores, juegos sueltos), compartida entre perfiles | Confirmado |
| R5 | Perfiles propios: cada perfil inicia sesión con sus propias cuentas; partidas y configuración separadas cuando sea posible | Confirmado |
| R6 | Cada sesión remota corre en su propio espacio aislado: video, audio y mandos | Confirmado |
| R7 | Varias sesiones simultáneas con perfiles distintos, sin cruce de audio ni de mandos | Confirmado |
| R8 | El escritorio sigue funcionando sin interrupciones mientras hay sesiones activas | Confirmado |
| R9 | La app de escritorio es donde se configura todo | Confirmado |
| R10 | La app de escritorio puede lanzar una consola local que funciona igual que una remota (mismo launcher, cualquier perfil libre), pero usa el monitor, audio y mandos del PC en vez de dispositivos aislados y sin streaming | Confirmado |
| R11 | Local y remotas pueden correr a la vez; el límite son los recursos del PC | Confirmado |
| R12 | 1 slot = 1 dispositivo: cada slot acepta solo el dispositivo emparejado con él | Confirmado |
| R13 | Al conectar se muestra el launcher estilo consola para elegir perfil | Confirmado |
| R14 | Un perfil no puede jugar en dos dispositivos al mismo tiempo | Confirmado |
| S1 | Máquina de desarrollo y pruebas: GPU NVIDIA RTX 4060 (8 GB de VRAM) | Confirmado |
| S2 | Distro CachyOS (basada en Arch, no inmutable) | Confirmado |
| S3 | Red doméstica de confianza; no se expone a internet | Supuesto |

## Referencias: podstage y Polaris

No se clona ni se copia código de ninguno. Se toman ideas y se documenta en un ADR por qué se adopta o descarta cada una.

| Referencia | Idea a estudiar | Por qué nos sirve |
| --- | --- | --- |
| [podstage](https://github.com/NicolasMunozC/podstage) | Steam Big Picture sin cabeza en Podman rootless | Prueba que una sesión aislada sin root es viable con NVIDIA |
| podstage | Biblioteca compartida por OverlayFS en solo lectura | Una instalación de juegos para todos los perfiles (R4) |
| podstage | Login, partidas y prefijos de Proton por sandbox | Modelo de perfil aislado (R5) |
| podstage | Seat de entrada dedicado y PipeWire privado por sesión | Mandos y audio no se cruzan (R6, R7) |
| podstage | NVENC vía CDI dentro del contenedor | GPU y encoder en contenedor rootless |
| podstage | `apps.json` de Sunshine generado por sesión | Punto de entrada para lanzar nuestro launcher en cada sesión |
| [Polaris](https://github.com/papi-ux/polaris) | «Spaces»: un espacio por jugador con su login, partidas y ajustes | Confirma el modelo de perfil = espacio aislado |
| Polaris | Planificador de slots por GPU (`max_seats`, `max_encoder_sessions`) | Cómo limitar sesiones según el hardware (R11) |
| Polaris | Gamescope Stream / sesión privada que no toca el escritorio | Sesiones remotas sin monitor (R6, R8) |
| Polaris | Importa Steam, Heroic, Lutris y carpetas de ROMs | Fuentes de la biblioteca unificada (R4) |
| Polaris | API HTTP que usan sus propias interfaces | Separar daemon y frontend con un contrato claro |
| Polaris | El juego se cierra al desconectarse el cliente | Lección: queremos sesión suspendida con tiempo de gracia |

**Licencias.** Open Console es GPL-3.0. podstage es MIT y Polaris, Sunshine y Moonlight son GPL-3.0: todos son compatibles, así que se puede incorporar código de ellos conservando avisos de copyright y atribución. Igual el camino por defecto es entender la idea y escribir lo propio. Esto no es asesoría legal.

## Arquitectura

Un daemon siempre activo (`ocd`) es el centro: conoce perfiles y biblioteca, y crea una sesión aislada por jugador. La app de escritorio y los clientes Moonlight solo hablan con el daemon o con su propia sesión.

```text
Un daemon orquesta sesiones aisladas que solo comparten el hardware

[App de escritorio: configuración | botón "Consola local"]   [Clientes Moonlight: TV, celular, Deck]
                 |                                                   :  (stream directo al Sunshine de su sesión)
                 v                                                   :
[ocd, servicio de usuario: API local | Perfiles | Biblioteca | Gestor de sesiones | Planificador de recursos]
                                     |                               :
        +----------------------------+-------------------------------+---------------+
        v                            v                                               v
[Slot local: este PC]         [Slot remoto: TV comedor]                      [Slot remoto: celular]
 Cualquier perfil libre       Cualquier perfil libre                         Cualquier perfil libre
 gamescope en el monitor      labwc headless (Steam en Xwayland)             labwc headless (Steam en Xwayland)
 Mandos y audio del PC        Sunshine + PipeWire privado                    Sunshine + PipeWire privado
 Sin streaming                Mandos uhid etiquetados por slot               Mandos uhid etiquetados por slot
                              Red propia (pasta, puertos publicados)         Red propia (pasta, puertos publicados)
        |                            |                                               |
[Lo único compartido: GPU (render y NVENC), CPU, juegos en solo lectura vía OverlayFS]

[Escritorio de Nicolas: sigue funcionando, sin compartir pantalla, audio ni entrada con las sesiones remotas]
```

**Componentes**

- **Daemon `ocd`.** Servicio systemd de usuario que arranca al iniciar sesión en el PC. Expone la API local, publica el servicio para Moonlight y crea, vigila y cierra sesiones.
- **App de escritorio.** Una sola app con dos vistas: administración (ventana, ratón: perfiles, biblioteca, sesiones activas) y consola (pantalla completa, mando). Se inicia con el PC (R1) y es la que lanza la consola local.
- **Perfiles.** Un perfil es un directorio con el `HOME` de su sandbox: login de Steam, config de legendary, partidas de emuladores, prefijos de Proton. Cada perfil inicia sus propias cuentas una sola vez desde la app de escritorio, que abre el sandbox como ventana en el PC («modo login», probado en fase 0); después las sesiones remotas arrancan con la sesión ya iniciada. Hoy el modo login monta el socket Wayland del escritorio sin restricciones (ver «Pendientes de diseño para la fase 1»).
- **Biblioteca unificada.** Índice de juegos con fuente (Steam, Epic, GOG, ROM, ejecutable), cómo lanzarlo y metadatos. Los archivos se comparten en solo lectura; cada perfil ve lo que sus cuentas pueden jugar.
- **Dueño de la biblioteca.** Un único actor instala y actualiza juegos y runtimes (el Steam del escritorio o un sandbox dedicado). Los perfiles nunca actualizan: en fase 0 cada Steam de perfil actualizó la biblioteca por su cuenta y dupliqó juegos enteros en su capa (18 GB en 15 minutos). Por perfil quedan solo los prefijos de Proton (con partidas) y la caché de shaders. OverlayFS no admite cambiar la capa inferior mientras hay slots que la montan, así que cómo actualiza el dueño sin romper los slots queda como pendiente de diseño de la fase 1.
- **Gestor de sesiones.** Un contenedor por sesión con su compositor y el launcher. En las remotas el compositor es labwc headless con Steam en su Xwayland (probado en fase 0; gamescope anidado en labwc falló y queda a investigar), y además cada una tiene su Sunshine, su PipeWire privado, su entrada aislada (mandos uhid etiquetados por slot, teclado y mouse por XTest dentro del slot) y su propia red (pasta) con los puertos de Sunshine publicados. Asigna puertos y respeta el límite de sesiones.
- **Planificador de recursos.** Decide cuántas sesiones caben según GPU, VRAM y NVENC, con prioridad configurable para la sesión local.

**Sesión local: un slot más, atado a este PC.** Funciona igual que una remota: abre el mismo launcher estilo consola, se elige cualquier perfil libre, y ese perfil monta su sandbox con sus cuentas y partidas. La única diferencia es la salida: en vez de video, audio y mandos virtuales aislados más Sunshine, usa los del PC (monitor, audio y mandos físicos) y no hay streaming. Usa gamescope en pantalla completa sobre el escritorio (no reemplaza la sesión gráfica), así el escritorio sigue vivo debajo y se vuelve con un botón. La regla de un perfil a la vez también la alcanza, y no toca a las sesiones remotas.

**Modelo de sesión: la sesión es de la conexión, el perfil se monta adentro.** Primero existe la sesión aislada de un cliente (video, audio y mandos); después el jugador elige perfil y el daemon arma dentro de esa misma sesión el sandbox del perfil (cuentas, partidas, Steam). Así elegir perfil no obliga a reconectar a otro puerto.

**Slots de consola: 1 slot = 1 dispositivo.** Cada slot («TV comedor», «Celular de Nicolas»…) es una instancia de Sunshine en su propio puerto con su sesión aislada, y queda atado al único dispositivo emparejado con él: ningún otro dispositivo puede conectarse a ese slot. La TV solo juega en el slot de la TV. Agregar un dispositivo nuevo es crear un slot nuevo desde la app de escritorio. La cantidad de slots activos a la vez la limita el planificador de recursos.

**Lo que cambia es lo de adentro.** El slot es fijo; el perfil no. Al conectar se ve nuestro launcher estilo consola (como Big Picture) y ahí se elige quién juega.

**Un perfil, una sesión a la vez.** Un perfil no puede estar activo en dos sesiones al mismo tiempo (remotas o local). Si ya está en uso, el launcher lo muestra como «en uso en TV comedor» y no deja elegirlo. Esto además evita que dos sesiones escriban las mismas partidas o el mismo login de Steam.

**Ciclo de una sesión remota**

1. El dispositivo empareja una vez su Moonlight con su slot; la app de escritorio aprueba ese emparejamiento por la API de Sunshine del slot y desde ahí el slot solo acepta ese dispositivo.
2. En Moonlight se toca el PC y luego la app «Open Console» (dos toques). El acceso directo de un toque no existe en Moonlight Android (probado en fase 0); se pospone, con una app cliente propia como opción futura.
3. Lo primero que se ve es nuestro launcher estilo consola con el selector de perfil; los perfiles en uso en otra sesión aparecen bloqueados.
4. Al elegir perfil, el daemon lo reserva para esta sesión y monta el sandbox del perfil en la sesión y abre su biblioteca; el jugador lanza el juego.
5. La sesión se cierra y libera el perfil cuando: el cliente se desconecta y vence la suspensión configurable, hay inactividad prolongada, o se fuerza el cierre desde la app de escritorio.

## Podman frente a Docker

Decisión (fase 0, `docs/adr/0001-container-runtime.md`): **Podman rootless**, detrás de una interfaz interna de «runtime de contenedores» para poder agregar Docker más adelante. Probado en tu PC: slot sin pantalla con NVENC, stream real a Moonlight, dos Steam con dos juegos a la vez, audio y mandos aislados por slot.

| Criterio | Podman rootless | Docker (rootful) |
| --- | --- | --- |
| Privilegios | Sin daemon root; cada contenedor corre como el usuario | Daemon como root; el grupo `docker` equivale a root |
| Encaje con «el escritorio es sagrado» | Alto: una sesión comprometida no es root en el host | Menor: un error en la sesión tiene alcance de root |
| Arranque con el PC | Servicios systemd de usuario y Quadlets, nativos | Servicio de sistema; integración de usuario menos directa |
| GPU NVIDIA | CDI (nvidia-container-toolkit) | Runtime NVIDIA o CDI |
| Dispositivos de entrada (`/dev/uhid`, `/dev/input`) y GPU (`/dev/dri`, CDI) | Sin `/dev/uinput` en el slot; mandos por `/dev/uhid` con un broker dentro del contenedor; una regla udev en el host (root una vez) | Más simple al correr como root (probable razón de Polaris), pero aislar los dispositivos del escritorio igual necesita la regla udev del host |
| Red para streaming | `--network=pasta` por slot con los puertos de Sunshine publicados (probado en fase 0); la red host compartiría con el escritorio el socket X11 abstracto del slot | Red host o bridge con puertos publicados |
| Experiencia previa | podstage ya lo probó con este patrón | Polaris lo usa; ecosistema más grande |

**Resultado de la fase 0:** mandos sin root dentro del slot (la regla udev del host sí requiere root una vez), red pasta con puertos propios por slot y dos slots transmitiendo con NVENC vía CDI a la vez. Queda medir la latencia; los límites conocidos están en «Pendientes de diseño para la fase 1».

## Stack recomendado

| Capa | Elección | Alternativa | Por qué |
| --- | --- | --- | --- |
| Daemon (`ocd`) | Rust + tokio, servicio systemd de usuario (confirmado) | — | Proceso siempre activo; control fino de procesos, cgroups y D-Bus |
| API local | JSON sobre socket Unix + WebSocket para eventos | gRPC | Simple de consumir desde la UI y desde scripts o agentes |
| App de escritorio y consola | Tauri 2 + Svelte o React, navegación por mando (Gamepad API) (confirmado) | — | App nativa de escritorio, sin servidores web que levantar a mano; una sola UI para administración y consola |
| Contenedores | Podman rootless, una imagen «runtime» por launcher | Docker; bubblewrap | Ver sección anterior |
| Compositor por sesión | labwc headless con Steam en su Xwayland (probado en fase 0); gamescope anidado a investigar | gamescope headless directo | gamescope anidado en labwc hizo que la UI de Steam se reiniciara en bucle (fase 0) |
| Streaming (servidor) | Sunshine, una instancia por slot en puertos distintos (decidido) | Wolf como referencia de modelo multicliente; servidor propio en Rust como opción futura | Maduro, probado en podstage y compatible con cualquier Moonlight |
| Streaming (cliente) | Moonlight sin modificar (PC → «Open Console»); el acceso directo de un toque no existe en Moonlight Android: se pospone y una app cliente propia queda como opción futura | Cliente propio (fork GPL), por ejemplo para entrar sin pasar por la lista de apps | Disponible en TV, celular, Deck y PC; alternativas cerradas (Parsec, Steam Remote Play) o con más latencia (WebRTC) |
| Audio | PipeWire privado por sesión | — | Aislamiento sin tocar el audio del escritorio |
| Entrada | Sin `/dev/uinput` en los slots. Mandos por `/dev/uhid` etiquetados por slot + broker dentro del contenedor + regla udev del host; teclado y mouse por XTest dentro del slot (probado en fase 0) | inputplumber; proxy de entrada propio | Los dispositivos virtuales siempre aparecen en el `/dev/input` del host; la etiqueta y la regla los dejan solo para su slot y fuera del escritorio |
| Biblioteca | Parsers propios: Steam (`libraryfolders.vdf`, appmanifest), legendary/Heroic, carpetas de ROMs + reglas de emulador | Importar desde Lutris | Lectura local, sin APIs de terceros |
| Metadatos y portadas | SteamGridDB (opcional, con API key) y caché local | IGDB | Estética de consola |
| Configuración | TOML en `~/.config/open-console/`, estado en SQLite | — | Declarativo y fácil de publicar |
| Empaquetado | PKGBUILD para CachyOS/Arch primero | Flatpak para la app más adelante | Es la máquina de desarrollo; otras distros después |

## Riesgos

El riesgo mayor es correr varias instancias de Steam con cuentas distintas sobre la misma biblioteca; se prueba en la fase 0 antes de diseñar nada encima.

| Riesgo | Impacto | Mitigación |
| --- | --- | --- |
| Dos Steam simultáneos con distintas cuentas sobre la misma biblioteca | Resuelto en fase 0 (dos cuentas, LEGO Worlds y Valheim a la vez) | Ver `docs/spikes/02-steam-sandboxes.md` |
| Cada Steam de perfil actualiza la biblioteca compartida | Alto: duplica juegos por perfil y llena el disco | Un único dueño de la biblioteca actualiza; actualizaciones desactivadas o escritura bloqueada en `common/` dentro de los sandboxes (a validar). Cómo actualiza el dueño sin cambiar la capa inferior bajo slots montados es pendiente de diseño de la fase 1 |
| Steam Families: el mismo juego en dos sesiones necesita dos copias | Medio | Mostrarlo en la UI («copia en uso») en vez de fallar en silencio |
| Anti-cheat (EAC, BattlEye) en contenedores y bajo Proton | Medio: algunos juegos online no corren en sandbox | Lista de compatibilidad; opción de lanzar fuera del sandbox solo en modo local |
| 8 GB de VRAM para 2 o 3 juegos a la vez | Alto: el límite real es render y VRAM, no NVENC | Planificador con límite configurable y prioridad para la sesión local |
| NVIDIA + labwc headless + CDI (y bibliotecas de 32 bits montadas desde el host) en drivers nuevos | Medio | Fijar versiones probadas; `ocd doctor` que valide el sistema (ver «`ocd doctor`» abajo) |
| Mandos que se filtran entre sesiones | Resuelto en fase 0 solo con un Sunshine cooperativo; requiere root una vez | Los dispositivos virtuales siempre aparecen en el `/dev/input` del host; una regla udev del instalador (`72-open-console-slot-input.rules`) y un grupo de sistema por slot los dejan solo para su slot e invisibles para el escritorio. Teclado y mouse van por XTest dentro del slot. Límite: cualquier proceso del slot con `/dev/uhid` puede crear dispositivos sin etiqueta o con etiqueta falsificada; pendiente de diseño de la fase 1 |
| Un segundo dispositivo se empareja con un slot ya usado | Bajo: rompe R12 | Regla: 1 dispositivo = 1 sandbox. Cada slot tiene su propio estado de emparejamiento y la app de escritorio solo ofrece emparejar slots vacíos; un dispositivo nuevo siempre recibe un slot nuevo. El rechazo se hace por la API de emparejamiento (sin probar; pendiente de la fase 1) |
| Perfil reservado que queda «trabado» si una sesión muere | Medio: el jugador no puede entrar | La reserva se libera cuando la sesión se cierra: por desconexión con vencimiento de la suspensión, por inactividad, o forzada desde la app de escritorio, que gestiona todo |
| Sesión local y escritorio compiten por mandos y audio | Medio | Asignación explícita de dispositivos a la sesión local; devolverlos al cerrarla |
| Epic y emuladores no tienen «cuenta por perfil» nativa | Bajo | Directorio de configuración y partidas por perfil (legendary, RetroArch) |
| Seguridad: el sandbox no es frontera de seguridad fuerte | Bajo en casa; alto al publicar | Solo red local. El emparejamiento se aprueba por la web UI/API de Sunshine de cada slot: sus credenciales deben ser propias de cada slot y las configura la app de escritorio al crear el slot. Hasta entonces, las credenciales por defecto de los spikes son inseguras en la LAN. Documentarlo |

**Límite de NVENC.** NVIDIA subió el límite de sesiones simultáneas en GeForce a 8 desde 2024 ([Tom's Hardware](https://www.tomshardware.com/news/nvidia-increases-concurrent-nvenc-sessions-on-consumer-gpus)); el cuello de botella será la GPU renderizando varios juegos, no el encoder.

**Steam Families.** Hasta 6 miembros; cada uno juega con su cuenta, partidas y logros; juegos distintos a la vez sí, el mismo juego a la vez requiere tantas copias como jugadores. Un baneo por trampas afecta a la familia.

**`ocd doctor`.** Decisión del dueño (fase 1, L110): empieza al final de la fase 1, antes de la siguiente, primero como comando y más adelante en la app de escritorio. Revisa lo que hoy deja una consola sin funcionar: el driver del PC frente al CDI y las bibliotecas de 32 bits, archivos CDI viejos en `/etc/cdi`, que `ocd` y la imagen hablen el mismo contrato, los permisos de los mandos, el firewall y el descubrimiento, la codificación de video y el espacio en disco. Cada fallo dice qué está mal y cómo arreglarlo.

## Decisiones

- [x] GPU y distro: RTX 4060 en CachyOS
- [x] Base del proyecto: sistema propio; podstage y Polaris como referencias
- [x] Runtime de contenedores: Podman rootless (ADR 0001)
- [x] Lenguaje y stack: Rust (daemon) + Tauri 2 (app de escritorio)
- [x] Servidor de streaming: Sunshine por slot; cliente: Moonlight sin modificar (PC → «Open Console»; la entrada de un solo paso se pospone)
- [x] Modelo de sesión: la sesión es de la conexión y el perfil se monta adentro
- [x] Licencia: GPL-3.0 (libre, copyleft, atribución obligatoria; permite uso comercial siempre que el código siga abierto)
- [x] Sesión local: un slot más atado a este PC; mismo launcher y perfiles que las remotas, con monitor, audio y mandos del PC y sin streaming
- [x] Puertos de Sunshine por consola: puerto base fijo por slot, 28989 + 100*(n-1), asignado al crear la consola y guardado en su config; `ocd` nunca lo recalcula
- [x] Firewall por consola: al crear una consola se abre su bloque de puertos solo para la subred local mediante un ayudante privilegiado `oc-firewall` (pkexec/polkit) que solo acepta el número de consola; se cierra al borrarla
- [x] Descubrimiento: cada consola se anuncia por mDNS (socket de Avahi del host montado en el slot) con su propio nombre de Sunshine, para que Moonlight la liste sola
- [ ] Nombre definitivo

## Roadmap

Cada fase cierra con un criterio que Nicolas puede probar en su PC.

| Fase | Entregables | Criterio de salida |
| --- | --- | --- |
| 0. Spikes | Dos sandboxes de Steam con cuentas distintas y dos juegos a la vez; Podman rootless con gamescope headless + Sunshine por slot + NVENC (resultado: labwc headless; gamescope anidado falló); aislamiento de mandos y audio; cliente Moonlight real contra un slot. Informe en `docs/spikes/` y ADRs | Los cuatro spikes documentados y decisión de runtime tomada |
| 1. Una sesión remota | `ocd` mínimo que levanta un slot aislado; launcher con selector de perfil dentro de la sesión; resolver los «Pendientes de diseño para la fase 1» | Desde Moonlight en la TV (PC → «Open Console») se abre el launcher, se elige perfil, se juega una hora sin cortes y el escritorio no se entera |
| 2. App de escritorio (primera versión) | App de escritorio: ver consolas y prenderlas y apagarlas; crear una consola para un dispositivo y emparejarla escribiendo el PIN; perfiles e importar partidas; agregar y confirmar juegos que no son de Steam (juegos agregados a mano); botón del doctor. No entran en esta primera versión: consola local en el monitor, calidad de imagen y portadas | Desde la app de escritorio se prende y apaga una consola, se crea una consola para un dispositivo y se empareja escribiendo el PIN, se crea un perfil y se importan sus partidas, se agrega y confirma un juego que no es de Steam, y el botón del doctor revisa el PC; todo sin la web UI de Sunshine ni la terminal |
| 3. Perfiles y multisesión | Perfiles con sus cuentas; biblioteca compartida; planificador de recursos; dos consolas a la vez se prueban junto con la app de escritorio | Dos remotas con perfiles distintos a la vez, sin cruce de audio ni mandos; se prueban junto con la app de escritorio |
| 4. Resto de la app de escritorio y consola local | Resto de la app de configuración (ver y desemparejar dispositivos sin la web UI de Sunshine ni su contraseña, y gestionar un dispositivo ya emparejado; clave de SteamGridDB; agregar o cambiar portadas de cualquier juego); calidad de imagen; vista consola con mando; sesión local en el monitor. Meta futura de esta fase, que no bloquea la fase 1 (estudio en `docs/spikes/08-sunshine-settings.md`): que lo útil del panel web de Sunshine se configure todo desde la app de escritorio, sin menús complicados ni páginas web aparte — dispositivos, calidad de imagen, sonido, controles, salud y registros, reiniciar la consola (usuario, 2026-12-26: «la idea es que todo sea configurable completamente desde la app de escritorio. No necesite tener que ir a menus complicados, ni paginas webs apartes, la idea es que sea una integracion completa») | Local y dos remotas a la vez, estables |
| 5. Biblioteca y robustez | Epic/GOG vía legendary, ROMs con emulador; arranque con el PC; sesión suspendida al desconectar | Todo arranca solo al prender el PC y se reconecta a una sesión suspendida |
| 6. Publicación | PKGBUILD, docs de hardware probado, licencia | Se instala en otro PC Arch siguiendo el README |

**Decisión del dueño (fases 2 y 3, orden del roadmap, 2026-12-27): la app de escritorio antes de la multisesión.** Textual: «Y la app de escritorio para cuando? Creo que es parte importante del producto como tal» y respondió «Si» a mover la primera versión de la app de escritorio justo después de la fase 1, antes de la fase de dos remotas. Alcance de esa primera versión: ver consolas y prenderlas y apagarlas; crear una consola para un dispositivo y emparejarla escribiendo el PIN; perfiles e importar partidas; agregar y confirmar juegos que no son de Steam; botón del doctor. Quedan para después, no en la primera versión: consola local en el monitor, calidad de imagen y portadas. Dos consolas a la vez se prueban junto con la app. Sin fecha: la estimación sale después de que elija un diseño. Motivo: el motor existe solo por CLI, y un dispositivo por consola, confirmar los juegos que no son de Steam y el doctor necesitan la app.

**Decisión del dueño (fase 2, app de escritorio, 2026-12-26): juegos instalados que no vienen de Steam.** Textual: «quizas los juegos que son tan manuales de configurar, podrian aparecer como que existen las instalaciones en el pc pero deben ser configurados y verificados en la app de escritorio antes de poder ejecutarse en las consolas como tal». El PC detecta los juegos instalados que no vienen de Steam (por ejemplo los accesos directos no-Steam de Steam, con su carpeta, ejecutable y Proton); la app los muestra como **pendientes**; la persona confirma los datos y los prueba una vez; solo entonces las consolas los listan y los abren. Consecuencia para el trabajo actual: el estado de un juego debe ser explícito y aditivo (listo, o no disponible con un motivo: B2, B4, B9); una consola solo lista juegos listos; nada de lo hecho ahora debe impedir añadir después el estado pendiente. La detección y ese estado pendiente **no se implementan todavía**.

**Decisión del dueño (fase 2, emparejamiento, 2026-12-27): una consola por dispositivo.** Textual: «Es que en teoria no deberiamos vincular dos dispositivos a 1 sola consola [...] La idea es crear consolas -> 1 dispositivo. Para que no pase eso. Igual no se si es posible limitarlo a que nadie mas se pueda conectar porque puede interferir con las resoluciones, pero igual con no parear mas de un dispositivo a la misma consola bastaria. Podria quedar para plan futuro averiguar como hacerlo.» El emparejamiento ya pasa por `ocd`, así que una consola rechaza un segundo dispositivo salvo que se reemplace al primero de forma explícita; así cada consola puede usar la resolución de su dispositivo. Queda como tarea futura después de la fase 1 (T13); impedir que otro dispositivo siquiera intente conectarse queda para averiguarlo más adelante.

Después de la fase 6 (idea, sin fecha): diseños de la consola creados por la comunidad. Los mantenedores los revisan y aprueban, y cada persona elige el que quiere para su consola. El launcher se construye desde la fase 1 con la pantalla separada de la lógica para permitirlo.

**Futuras features (ideas, sin fecha):**

- **Iconos de botones según el mando conectado** (PlayStation, Xbox, Switch): se detectan automáticamente a partir de lo que informa Moonlight, con una elección manual en la app de escritorio cuando se quiera forzar; si no se conoce el tipo, se usan los de Xbox.
- **Menú de juegos del launcher con el estilo del menú de podstage** (launcher de la consola, no la app de escritorio): la card del juego con su carátula, debajo el nombre y más abajo una pequeña descripción, tiempo de juego o algo interesante; de fondo se ve blurreada la imagen horizontal del juego; abajo el menú de botones con estilo glassy; arriba se mantiene el perfil a la izquierda y la hora a la derecha, con un poco de ese estilo glassy. Idea del dueño (2026-12-28), no prioritaria: «me gusta el menu de los juegos, fijate como se ve la card del juego con la caratula, debajo el nombre, y abajo un pequeño descripcion o tiempo de juego u algo interesante. De fondo se ve blurreado la imagen horizontal del juego. Abajo se ve el menu de botones como con un estilo glassy. Lo de arriba me gusta como la tenemos actualmente, perfil a la izquierda hora a la derecha. Pero me gustaria que adoptara un poco ese estilo glassy» y «Pero esto no es primordial, sigamos con lo que nos compete para avanzar en el producto.» Hay una captura de referencia guardada localmente en `spikes/.state/reference/` (no está en el repositorio).
- **Esconder el puntero del ratón**: la interfaz ya lo oculta; terminarlo de pulir en todos los flujos espera a que los juegos abran de forma fiable.
- **Juegos de emuladores (Eden, Lichii), un emulador a la vez** (usuario: "Los emuladores los vemos despues uno en uno. Como una feature futura"). El 2026-12-28 el dueño pidió jugar Pokopia (Lichii) en una consola y lo dejó para después («No, lo dejamos para despues no mas»); una prueba manual mostró que el emulador arranca dentro de la imagen de la consola, pero el launcher queda delante de toda ventana que no lanzó él mismo, así que un emulador tiene que ser un tipo de juego real.
- **Botones de destrabar con espera**: al abrir un juego solo está disponible «Cancelar» desde el primer momento; los demás botones aparecen a los 30 segundos, o al instante si la fuente pide una respuesta o hay un error, para invitar a esperar en vez de apretar (idea del dueño, 2026-12-27, no primordial; L123 de `odd/tasks/phase-1-remote-session.md`).

## Pendientes de diseño para la fase 1

**Decisiones de Nicolas (fase 0, L27):** el dueño de la biblioteca es el primer slot/perfil y actualiza solo cuando ningún otro slot la tiene montada; los mandos siguen creándose dentro del slot (aislamiento entre slots verificado) y el caso de un slot malicioso que cree dispositivos sin marca queda como riesgo aceptado para uso doméstico, a revisar antes de publicar para terceros; el modo login y su socket restringido se diseñan junto con la UI de escritorio.

**Decisión de Nicolas (fase 1, L7): puertos de Sunshine por consola.** Cada consola (slot aislado) n tiene un puerto base fijo propio: 28989 + 100*(n-1) (28989, 29089, ..., 29689 para 8 consolas; bloques 28984..=29710, por ejemplo 29084-29110). No se usa +1 porque un Sunshine ocupa un bloque de unos 27 puertos alrededor de su base (base-5 emparejamiento HTTPS, base HTTP, base+1 web UI, ~base+9..base+13 UDP de video, control y audio, base+21 RTSP) y chocaría con el siguiente; los pasos de 100 dan margen y rangos de firewall simples por consola. La base se movió de 49289 a 28989 (L33) para quedar por debajo del rango efímero por defecto de Linux (32768-60999): con 49289 un socket UDP saliente (por ejemplo QUIC de un navegador) podía ocupar un puerto del bloque entre dos arranques y hacer que la consola se negara a arrancar al azar; si el ip_local_port_range del host cubre o solapa el bloque, el error de puerto ocupado lo indica y propone net.ipv4.ip_local_reserved_ports como remedio. Los configs cargados siguen usando el puerto guardado. El puerto se asigna una sola vez al crear la consola y queda en su config: `ocd` nunca lo recalcula ni lo cambia (borrar la consola 2 no mueve la 3). Al crear se toma el primer índice libre y se comprueba que todo el bloque esté libre en el host (por ejemplo, sin chocar con un Sunshine del escritorio en 47989). Cada consola guarda su propio estado persistente de Sunshine (certificado y uniqueid), nunca compartido, para que Moonlight la vea como un host distinto aunque comparta IP; el emparejamiento de Moonlight depende de esa identidad y no del puerto, así que cambiar el puerto no obliga a re-emparejar (basta volver a agregar IP:puerto_nuevo y Moonlight reconoce el mismo UUID) y re-emparejar solo hace falta si se regenera el estado de Sunshine o se elimina el cliente; esto último es conocimiento de Moonlight/Sunshine y queda por confirmar con celulares reales en la prueba de dos sesiones. Reutilizar el índice de una consola borrada es inocuo (UUID nuevo); como mucho queda una entrada vieja en Moonlight.

**Decisión de Nicolas (fase 1, L8): firewall y descubrimiento.** Al crear una consola hay que abrir su bloque de puertos, porque con el firewall activo (ufw) la consola no se puede usar desde la red; la app y `ocd` siguen sin privilegios y lo hace un ayudante pequeño `oc-firewall` por pkexec/polkit (pide la contraseña del sistema). El ayudante solo acepta el número de consola y calcula él mismo el bloque (base 28989 + 100*(n-1), desde base-5 hasta base+21, TCP y UDP), nunca puertos arbitrarios; abre solo para la subred local, marca las reglas con un comentario tipo `open-console console n`, las quita exactamente al borrar la consola y detecta ufw, firewalld, nftables o ninguno. Con mDNS habilitado abre además 5353/udp para la subred local una sola vez. Riesgo: un ayudante privilegiado es superficie de seguridad (riesgo ítem 2) y debe ser mínimo y validar sus argumentos. Además, cada consola se anuncia por mDNS para que Moonlight la liste sola: se monta el socket de Avahi del host (`/run/avahi-daemon/socket`) dentro de cada slot y cada Sunshine usa su propio nombre (`sunshine_name`, por ejemplo «Open Console n»). Riesgo aceptado para uso doméstico, a revisar antes de publicar para terceros: un slot puede publicar registros mDNS arbitrarios en la red local por ese socket; no le da ningún otro acceso al host. Queda por probar en un spike. Observado: el slot rootless con pasta funciona en la red local en cuanto el firewall permite el bloque; sin mDNS hay que agregar el host a mano como IP:puerto.

**Observación de la prueba humana (fase 1, L9): consolidar al dueño y loopback.** «Verificar integridad» en el perfil dueño abre los archivos en lectura/escritura, así que OverlayFS copia el juego entero y los directorios de herramientas de Steam a la capa del dueño (4,8 GB para 3 archivos reparados): la biblioteca real no cambia (S8 se cumple), pero sin un paso de **consolidación** —aplicar la capa del dueño sobre la biblioteca real cuando ningún slot la monta— las actualizaciones del dueño duplican disco para siempre; queda como pendiente nombrado de T5. Además, el reenvío de pasta solo escucha en IPv4: `https://localhost:<puerto>` falla si `localhost` resuelve a `::1` y `https://127.0.0.1:<puerto>` funciona, así que la app debe mostrar `127.0.0.1` o los slots deben escuchar también en IPv6.

La fase 0 probó el camino cooperativo; la revisión posterior dejó estos puntos abiertos, que se resuelven antes de construir encima:

1. **Dispositivos de entrada fuera del alcance del slot.** Cualquier proceso del slot con `/dev/uhid` puede crear dispositivos sin etiqueta o con etiqueta falsificada. Opciones: crear los dispositivos fuera del slot (por ejemplo, un servicio del host) o validar las etiquetas en vez de confiar en ellas.
2. **Socket Wayland restringido para el modo login.** Hoy el modo login monta el socket de Hyprland sin restricciones, así que el sandbox alcanza captura de pantalla, teclado y puntero virtuales y portapapeles del escritorio. Opciones: security-context-v1 o permisos del compositor.
3. **Actualización segura de la biblioteca por su dueño.** OverlayFS no admite cambiar la capa inferior mientras hay slots que la montan. Opciones: actualizar solo cuando no hay slots corriendo, o capas inferiores versionadas (snapshots).
4. **Credenciales de administración por slot.** La web UI/API de Sunshine de cada slot usa credenciales propias, configuradas por la app de escritorio al crear el slot, y su puerto de administración escucha solo en loopback.
5. **gamescope anidado.** Investigar por qué la UI de Steam se reinicia en bucle dentro de gamescope anidado en labwc, o usar gamescope solo por juego.
6. **Rechazo del segundo dispositivo.** Probar que el slot rechaza a un segundo dispositivo por la API de emparejamiento (R12).

## Documentación para agentes

Antes de la primera línea de código, el repositorio debe tener estos documentos; cada agente recibe una fase o un ADR como tarea, con criterios de aceptación verificables.

| Archivo | Contenido | Cuándo |
| --- | --- | --- |
| `README.md` | Qué es, estado, cómo probarlo | Fase 0 |
| `docs/VISION.md` | Visión, principios y no-objetivos | Fase 0 |
| `docs/ARCHITECTURE.md` | Componentes, ciclo de vida de una sesión, modelo de aislamiento, diagrama | Fase 0 |
| `docs/REFERENCES.md` | Qué se toma de podstage y Polaris y por qué | Fase 0 |
| `docs/adr/0001-...md` | Decisiones: runtime de contenedores, lenguaje, streaming, licencia | Fase 0 y cada decisión nueva |
| `docs/PROFILES.md` | Qué se aísla, qué se comparte, estructura en disco | Fase 3 |
| `docs/API.md` | Contrato de `ocd`: endpoints y eventos | Fase 1 |
| `docs/LIBRARY.md` | Formato de cada fuente y modelo de juego unificado | Fase 5 |
| `docs/HARDWARE.md` | GPUs y distros probadas, límites conocidos | Fase 0, se actualiza |
| `AGENTS.md` | Reglas para agentes: cómo compilar, probar, convenciones, qué no tocar | Fase 0 |
| `ROADMAP.md` | Fases con criterios de salida, enlazadas a issues | Fase 0 |

**Forma de trabajar con agentes**

1. Un issue por entregable, con criterio de aceptación y la fase.
2. Un agente por issue, en su propia rama; las pruebas con GPU las corre Nicolas en su PC.
3. Los spikes de la fase 0 producen un informe en `docs/spikes/` y un ADR, no código de producción.
4. `ocd doctor` crece en cada fase y es la prueba de humo que valida el hardware: revisa el driver del PC frente al CDI y las 32 bits, archivos CDI viejos en `/etc/cdi`, el contrato entre `ocd` y la imagen, permisos de mandos, firewall y descubrimiento, codificación de video y espacio en disco, y cada fallo dice qué está mal y cómo arreglarlo (ver arriba).
