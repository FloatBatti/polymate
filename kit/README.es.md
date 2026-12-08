# poly

[![tests](https://img.shields.io/github/actions/workflow/status/FloatBatti/polymate/tests.yml?branch=main&label=tests&logo=github)](https://github.com/FloatBatti/polymate/actions/workflows/tests.yml)
[![license](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![PowerShell](https://img.shields.io/badge/PowerShell-7.5%2B-blue?logo=powershell&logoColor=white)](https://learn.microsoft.com/powershell/scripting/install/installing-powershell)

[Read in English](README.md)

**Una configuración de Claude Code que puedes llevar a cualquier lado.** poly guarda en un repositorio git todo lo que hace que Claude Code trabaje como te gusta (instrucciones, flujo de trabajo, subagentes, skills, plugins, servidores MCP, ajustes) y lo instala en cualquier máquina con un solo comando.

Son archivos de texto y un script de PowerShell, solo para Claude Code. Con Gentle Shell instalado, también ejecuta el instalador propio de Gentle AI, que viene en el paquete de Gentle Shell, y toma de él la edición de Gentle AI para Claude Code (ver [Gentle Shell](#gentle-shell-el-otro-motor-de-la-app)). Está inspirado en [gentle-ai](https://github.com/Gentleman-Programming/gentle-ai), con el que no tiene relación oficial; [NOTICE](NOTICE) detalla el material que reutiliza.

## Qué incluye

- **Un flujo de trabajo en `CLAUDE.md`.** Las reglas de Gentle AI, tal como su instalador las escribe para Claude Code (con Gentle Shell instalado), y después las propias de poly. Con ellas, ODD dimensiona cada tarea, registra las grandes en un documento por funcionalidad, trabaja con los tests primero y cierra cada cambio con una línea de riesgo (Risk). Cuando un cambio toca algo delicado (datos, seguridad, contratos que usan otros, concurrencia, entrega), la revisión basada en recibos de Gentle AI lo controla antes de publicarlo.
- **Subagentes con el modelo que elijas.** El explorador, el ejecutor y el verificador de Gentle Shell para ODD, los lentes de revisión y el refutador de Gentle AI, y los jueces y el corrector de Judgment Day. Elige un preset (equilibrado, rendimiento, económico) o un modelo y un nivel de esfuerzo por agente desde el menú.
- **Tus skills y plugins, reproducibles.** Las skills escritas aquí se guardan en el repositorio. Las skills de terceros se instalan desde sus propios repositorios en un commit fijo, así que solo cambian cuando las actualizas. Los plugins y los marketplaces figuran en un manifiesto.
- **Copias de seguridad y simulación.** Nada se sobrescribe sin hacer antes una copia, y cada cambio se puede previsualizar. poly conserva sus 10 copias más recientes y la primera, la de su primera ejecución: los archivos que esa ejecución cambió, tal como estaban antes.

## Cómo funciona el flujo de trabajo: ODD y RDD

Las dos ideas vienen de [gentle-ai](https://github.com/Gentleman-Programming/gentle-ai), creado por Alan Buscaglia ([Gentleman Programming](https://github.com/Gentleman-Programming)). poly toma su flujo de trabajo del instalador de Gentle AI, las reglas que escribe en `CLAUDE.md` para Claude Code, y agrega después las propias; copia sus agentes desde Gentle Shell. Sin el instalador, `CLAUDE.md` recibe solo las reglas de poly.

### ODD: Organic Driven Development

ODD es la forma en que el agente atiende cada pedido, sin que tengas que pedirle un flujo de trabajo ni un plan. Reemplazó al Spec Driven Development (SDD) anterior de gentle-ai, que recorría las mismas fases de planificación para un arreglo de una línea que para una funcionalidad nueva. Con ODD el esfuerzo se ajusta al pedido:

1. **Autorizar.** Decidir si el pedido es un cambio. Las preguntas, explicaciones, revisiones y planes son de solo lectura.
2. **Explorar.** Leer el código y los requisitos que la decisión necesita, y nada más.
3. **Resolver la incertidumbre.** Hacer una sola pregunta, y solo ante una decisión de producto real; después, esperar la respuesta.
4. **Dimensionar.** Una tarea es pequeña cuando se entiende, no toca nada delicado y se podría terminar solo con el pedido y `git diff`. Si no, es grande. La cantidad de archivos, tests o comandos nunca lo decide.
5. **Registrar, solo en tareas grandes.** Antes del primer cambio, escribir `odd/tasks/<funcionalidad>.md`: tus palabras exactas como especificaciones numeradas, una línea por tarea y un registro de decisiones. Una copia va a la memoria de Engram, para que el trabajo pueda retomarse en otra sesión.
6. **Implementar.** Tests primero cuando un test tiene sentido: un test que falla por cada regla que pediste, un test por cada comando existente que el cambio toca, y la salida de esos comandos comparada antes y después del cambio. Las tareas grandes se confirman en commits de unas 400 líneas cambiadas, en una rama propia.
7. **Cerrar.** Informar lo verificado, cada comprobación que falló o se omitió, el paso siguiente y una línea de riesgo que nombra qué podría salir mal.

### RDD: Receipt-Driven Development

RDD es la revisión de gentle-ai para un cambio terminado. Congela el cambio exacto antes de que nadie lo lea, decide qué tan a fondo revisarlo según su riesgo, admite una sola corrección acotada y nunca hace commit, push ni abre un pull request por ti. La ejecuta el programa propio de Gentle AI, `gentle-ai`, y con Gentle Shell instalado poly le da a Claude Code sus reglas, agentes y hooks (ver [Gentle Shell](#gentle-shell-el-otro-motor-de-la-app)):

- **Cuándo:** las reglas de Gentle AI hacen que el agente evalúe cada cambio terminado (`gentle-ai review assess`); uno de alto riesgo se revisa cuando das tu acuerdo. `/rdd disable` apaga la revisión, `/rdd enable` la vuelve a prender y `/rdd` dice si está prendida (`gentle-ai review mode`).
- **Cómo:** `gentle-ai` congela el cambio, ejecuta un revisor nuevo de Claude Code sin herramientas por cada lente que elige (riesgo, resiliencia, legibilidad, confiabilidad), un refutador para los hallazgos graves y un validador para la única corrección, y guarda sus recibos en `.git/gentle-ai` del repositorio. Sus hooks revisan el estado de la revisión al empezar una sesión y al terminar un turno.
- **Resultado:** aprobado, corrección requerida o escalado. Es información, no un permiso: el commit, el push y el merge siguen siendo decisión tuya.

La skill **Judgment Day** queda para una revisión que pidas por su nombre: dos jueces ciegos leen una copia congelada del cambio, y solo se corrigen los problemas graves, después de preguntarte.

## Gentle Shell, el otro motor de la app

Polymate usa Claude Code y Gentle Shell, y los dos deberían conocer las mismas skills y los mismos agentes. Cuando la app ejecuta `install`, le indica el paquete de Gentle Shell y su carpeta de agente (`POLYMATE_GENTLE_PACKAGE`, `POLYMATE_GENTLE_DIR`):

- El instalador de Gentle AI, `gentle-ai`, que el paquete trae en `.gentle-ai/v<versión>/` (o el que nombre `POLYMATE_GENTLE_AI`), se ejecuta para su edición de Claude Code (`install --agent claude-code --components persona,skills`) en una carpeta de preparación con un HOME propio, nunca en tu carpeta de Claude Code, con su telemetría (`DO_NOT_TRACK=1`) y su autoactualización apagadas, y se detiene si no terminó a los 120 segundos (`POLYMATE_GENTLE_AI_TIMEOUT` fija otros segundos). poly toma de él la parte de Gentle AI de `CLAUDE.md`, dentro de la sección de poly y antes de las reglas propias de poly; las skills y los agentes que escribe (`installer` en `manifest/gentle.json`: judgment-day, los lentes de revisión y el refutador, go-testing, skill-registry y más), tal como los escribió, con el modelo que elegiste; y sus hooks, salvo los de telemetría, cada uno llamando por su ruta completa entre comillas a una copia del `gentle-ai` que se ejecutó, que install guarda en `~/.claude/poly/bin/gentle-ai` con la extensión del instalador cuando tiene solo letras y dígitos (`.exe`, `.cmd`, etc.), escrita entera a través de un archivo temporal y de nuevo solo cuando cambia el instalador (hasta que se pueda escribir una primera copia, los hooks llaman al instalador mismo, e install lo dice), así los hooks siguen funcionando cuando Gentle Shell reemplaza su carpeta `.gentle-ai/v<versión>/`; `doctor` avisa cuando el programa de un hook de Gentle AI no está, o cuando los hooks llaman al instalador porque la copia no está, y `export` deja afuera los hooks que nombran la copia o el instalador por su ruta en esta máquina, mientras que un hook tuyo que llama a `gentle-ai` por su nombre se conserva (install lo deja afuera solo cuando ejecuta lo mismo que uno de los hooks de Gentle AI para el mismo evento, así no se ejecuta dos veces). `settings.json` también recibe `DO_NOT_TRACK=1` y `GENTLE_AI_NO_SELF_UPDATE=1` en `env`, así lo que Claude Code ejecuta de él tampoco envía telemetría ni se actualiza solo. Tu modo de permisos, tu estilo de salida, los servidores MCP y el resto de `settings.json` siguen siendo de poly. La app pone ese `gentle-ai` primero en el PATH de cada pestaña de Claude Code, porque las reglas de Gentle AI y `/rdd` lo llaman por su nombre. Una ejecución se conserva mientras no cambien el alcance, la elección del flujo de trabajo, la persona ni el instalador; si cambias uno en el menú, se ejecuta de nuevo. Si el paquete no lo trae, falla, se detiene o escribe algo que poly no puede leer, `install` y `doctor` lo dicen, `CLAUDE.md` recibe solo las reglas de poly, y el paquete da lo que tiene. Solo para toda la máquina, no para un proyecto.
- La versión propia de Gentle Shell de branch-pr, chained-pr, cognitive-doc-design, comment-writer, design, gentle-ui-design, issue-creation, judgment-day, skill-creator, skill-improver, tui-design y work-unit-commits (las que el instalador no escribe), el documento que enlazan, sus agentes de flujo de trabajo (gentle-ai-explore, gentle-ai-verify, gentle-ai-worker) y sus agentes de Judgment Day (cuando el instalador no los escribe) van a Claude Code. Los agentes reciben los nombres de herramientas de Claude Code, en su frontmatter y en su texto, las herramientas de CodeGraph y Engram de los servidores MCP que instala poly, y el modelo y el esfuerzo que elegiste; si el texto de uno todavía nombra una herramienta que Claude Code no tiene, aparece un aviso. El verificador corre dos ayudantes del paquete, que `install` nombra en `settings.json` (`env`: `GENTLE_PI_VERIFIER_PREPARER`, `GENTLE_PI_VERIFIER_PROBE_RUNNER`; en un proyecto, `settings.local.json`), como hace Gentle Shell para él; `doctor` revisa que nombren archivos que existen, aunque corra desde una terminal. Los agentes de flujo de trabajo reemplazan a los anteriores odd-explorer, odd-verify y odd-worker de poly: `install` los borra después de una copia de respaldo, y el modelo que hayas elegido para uno pasa a su reemplazo. La lista está en `manifest/gentle.json`. Un archivo que agregues dentro de una de esas carpetas de skill se queda: `install` lo nombra y solo lo borra con `-Prune`, después de una copia de respaldo.
- Las skills del catálogo y los servidores MCP van también a Gentle Shell, salvo engram, que Gentle Shell ya trae; un servidor que ya tenga queda como está. Al actualizar una skill del catálogo también se actualiza la copia de Gentle Shell.

Sin Gentle Shell no se copia nada: lo que copió una instalación anterior se queda, y `install` y `doctor` dicen qué falta.

## Primeros pasos

poly viene dentro del repositorio [Polymate](https://github.com/FloatBatti/polymate), en su carpeta `kit/`; ese repositorio es privado, así que los instaladores de una línea de abajo necesitan acceso a él.

poly se llamaba batrix. Su próxima instalación conserva lo que dejó batrix: las elecciones guardadas en `float.local.json` (el próximo guardado escribe `poly.local.json`), la sección de `CLAUDE.md` marcada con `float:`, las copias `float-<hora>` y las skills que instaló; reemplaza el comando `batrix` por `poly`.

Necesitas [Claude Code](https://code.claude.com/docs/en/setup). El instalador comprueba que tengas git y PowerShell 7.5 o posterior, y en Windows ofrece instalarlos.

**Windows**: ejecuta esto en PowerShell, o descarga [`install.cmd`](install.cmd) y haz doble clic:

```powershell
irm https://raw.githubusercontent.com/FloatBatti/polymate/main/kit/install.ps1 | iex
```

**macOS y Linux:**

```bash
curl -fsSL https://raw.githubusercontent.com/FloatBatti/polymate/main/kit/install.sh | bash
```

El instalador clona Polymate en `~/poly` (define `POLYMATE_HOME` para elegir otra carpeta), agrega el comando `poly` a tu PATH y abre el menú. Vuelve a ejecutarlo cuando quieras para actualizar. Para hacerlo a mano:

```powershell
git clone https://github.com/FloatBatti/polymate
cd polymate/kit
./poly.ps1
```

Cada instalación agrega el comando `poly` a tu PATH si falta, sin importar cómo obtuviste poly.

`poly` abre el menú desde cualquier carpeta. Los menús están en inglés o en español: la primera vez eliges uno, y **Idioma / Language** en el menú lo cambia. La consola dibuja en color verdadero; define `NO_COLOR=1` para texto plano. **Configurar** te guía por nueve pasos con las flechas, la barra espaciadora y Enter:

1. **Dónde:** de forma global, para todos los proyectos de esta máquina (`~/.claude`), o solo para el proyecto de la carpeta actual (su carpeta `.claude` y `.mcp.json`, que puedes incluir en el repositorio para que tu equipo tenga la misma configuración).
2. **Persona:** Gentleman (mentor cálido, español rioplatense), Neutral (el mismo mentor, con voz neutra) o ninguna.
3. **Respuestas:** concisas (sin preámbulo ni resúmenes), normales o detalladas.
4. **Componentes:** el flujo de trabajo, los temas y cada servidor MCP (memoria Engram, CodeGraph, Context7...).
5. **Permisos:** preguntar antes de usar herramientas, o usarlas sin preguntar.
6. **Plugins** para instalar.
7. **Skills** para instalar.
8. **Modelos de los subagentes:** un preset (equilibrado, rendimiento, económico) o un modelo y un nivel de esfuerzo por agente. Cada pantalla explica qué hace el agente, para que sepas dónde conviene un modelo potente.
9. **Resumen:** instalar ahora, previsualizar lo que cambiaría o solo guardar las elecciones.

Tus elecciones se guardan en `poly.local.json` (en un proyecto, en su `.claude/poly.local.json`). Sin ese archivo, `install` instala todo lo del repositorio. Reinicia Claude Code después de instalar.

**Tus propias reglas en `CLAUDE.md` están a salvo.** poly guarda sus reglas entre `<!-- poly:start -->` y `<!-- poly:end -->` y solo reemplaza esa sección; escribe tus reglas fuera de ella. Si ya tenías un `CLAUDE.md`, la primera instalación pone la sección de poly arriba y deja tu texto debajo (además, una copia del archivo va a las copias de seguridad). `doctor` y `export` miran solo la sección de poly, así que tus reglas nunca llegan al repositorio.

Una configuración de proyecto deja fuera lo que Claude Code lee solo de tu carpeta de usuario (temas y opciones de plugins) y las preferencias personales, como tu modelo predeterminado. Su `.claude/settings.json` está pensado para incluirse en el repositorio, así que contiene solo lo que es seguro compartir (permisos sin el modo de permisos, hooks, y plugins de marketplaces de GitHub o git). Tu estilo de salida, tu modo de permisos y los plugins de marketplaces en carpetas locales van a `.claude/settings.local.json`, que Claude Code deja fuera de git (poly también agrega ese archivo y `.claude/poly.local.json` al `.git/info/exclude` del repositorio cuando todavía no se ignoran; tu `.gitignore` nunca se edita). En `settings.local.json` poly solo maneja `permissions.defaultMode`: tus propias entradas de allow y deny se mantienen. Tu carpeta personal nunca se trata como un proyecto: abre poly dentro de la carpeta de un proyecto para configurarlo.

Este repositorio también es mi propia configuración: haz un fork para cambiar los valores predeterminados, el catálogo de plugins y skills, o el flujo de trabajo.

## Comandos

| Comando | Qué hace |
| --- | --- |
| `poly` o `./poly.ps1` | Abre el menú: configurar, cambiar modelos, actualizar poly, sus herramientas o sus skills, quitar lo que no maneja, revisar, listar, ver las copias de seguridad y optimizar tu `CLAUDE.md`, y cambiar entre la configuración global y la de este proyecto. Su encabezado muestra la rama y el commit de poly, el alcance y si poly está al día; una ★ marca poly, las herramientas o las skills cuando hay algo más nuevo, según una comprobación que el menú ejecuta en segundo plano (`check-updates`). |
| `poly setup` | Va directo a los nueve pasos de configuración. |
| `poly upgrade` | Actualiza poly (`git pull`) y lo reinstala con tus elecciones. También está en el menú como **Actualizar poly**. |
| `./poly.ps1 models` | Cambia los modelos de los subagentes: un preset, o un modelo y un nivel de esfuerzo por agente. |
| `./poly.ps1 install` | Hace que esta máquina coincida con tus elecciones, sin el menú. Copia cada archivo que reemplaza en `~/.claude/backups/` y conserva ahí las 10 copias de poly más recientes y la primera. Señala los plugins, servidores MCP y skills que instaló y que el repositorio ya no lista (`doctor` los cuenta como diferencias). `-DryRun` lo previsualiza; `-Prune` además borra los archivos manejados que el repositorio ya no tiene y quita esos plugins, servidores y skills, después de una copia de seguridad; `-SkipPlugins` no toca los plugins. En una terminal, install dibuja una sola pantalla que se actualiza (una barra con el porcentaje, cada sección con su estado y las últimas líneas de lo que hizo) y termina con un recuadro que cuenta lo que cambió, lista cada aviso e indica dónde están las copias de seguridad y el registro completo (`~/.claude/poly-install.log`, que solo puede leer tu usuario; los secretos de MCP se ocultan ahí y en pantalla); cuando su salida va a un archivo o a otro programa, muestra el listado de siempre, y `POLYMATE_PLAIN=1` lo muestra siempre. Las carpetas de skills que poly no instaló, como las tuyas, nunca se borran: `poly extras` lista las que tienen un `SKILL.md` y no toca las carpetas sin él. Si `-Prune` no puede quitar una skill o un plugin, install dice por qué, sigue con el resto y termina con código 1. |
| `poly backups` | Lista las carpetas de copias de seguridad de poly, de la más reciente a la más antigua, con la ruta completa de cada archivo `.md` que contienen (`CLAUDE.md`, estilos de salida, agentes, skills), y marca la primera, que siempre se conserva. También está en el menú, en **CLAUDE.md y copias de seguridad**. |
| `poly optimize` | Le pide a Claude (`claude -p`) que diga tu parte de `CLAUDE.md` en menos palabras y que nombre las reglas que contradicen las de poly. **Usa el consumo de tu cuenta de Claude**, y lo avisa antes de llamar a Claude. Muestra los cambios en orden y reemplaza tu parte solo si respondes `y`, después de una copia de seguridad; la sección de poly nunca cambia. Claude se ejecuta sin herramientas ni servidores MCP, así que solo puede responder. `-DryRun` no llama a nada. También está en el menú, en **CLAUDE.md y copias de seguridad**. |
| `./poly.ps1 doctor` | Informa qué difiere entre tus elecciones y esta máquina: archivos, ajustes, servidores MCP, modelos de los subagentes, plugins y herramientas que faltan. No cambia nada. |
| `./poly.ps1 export` | Trae los cambios de esta máquina de vuelta al repositorio; tus elecciones personales (persona, largo de las respuestas, modo de permisos, modelos, elementos deseleccionados) quedan fuera. Revisa con `git diff` y haz commit. |
| `./poly.ps1 list` | Lista todo lo que maneja poly y si está instalado aquí. |
| `poly tools` | Muestra la versión de cada programa que usa la configuración (Claude Code, CodeGraph, Engram, git, Node.js) y si hay una más nueva. `poly tools codegraph` lo actualiza. También está en el menú como **Actualizar herramientas**, donde marcas cuáles actualizar. |
| `poly skills` | Muestra cada skill de terceros seleccionada: el commit instalado y si su repositorio tiene uno más nuevo. `poly skills archify` instala el commit más nuevo solo para esta máquina: queda guardado en `poly.local.json`, así `manifest/skills.json` y tu carpeta de poly quedan limpios, hasta que poly fije otro commit. También está en el menú como **Actualizar skills**. |
| `poly extras` | Lista los plugins, servidores MCP y skills (carpetas con un `SKILL.md`) de esta máquina que poly no maneja (igual ocupan contexto en cada sesión). `poly extras higgsfield skill:mi-skill` los quita: los plugins se desinstalan conservando sus datos, los servidores MCP se quitan después de copiar su archivo y las carpetas de skills se mueven a las copias de seguridad. Lo que se quita también sale del registro de lo que instaló poly, así que una carpeta que crees después con ese nombre es tuya y nunca se borra. Un nombre que existe en dos tipos necesita su tipo (`mcp:`, `plugin:`, `skill:`), contando lo que maneja poly; los nombres que difieren solo en mayúsculas necesitan el exacto, y cuando poly maneja ese nombre (en el tipo escrito, o en cualquier tipo si no se escribió ninguno), el sobrante se quita solo con su propio nombre exacto. Las carpetas de la lista `exclude` de `poly.json` y las skills que sincroniza la app nunca se listan. `doctor` también los muestra, sin contarlos como diferencias. También está en el menú como **Quitar sobrantes**, donde nada está marcado hasta que lo marques. |
| `./poly.ps1 update` | Para quienes mantienen poly: mueve los commits fijados en `manifest/skills.json` al más nuevo de cada repositorio y los instala. Revisa con `git diff` y haz commit. |
| `poly check-updates` | Guarda en `poly.cache.json` qué tiene algo más nuevo entre poly, sus herramientas y las skills seleccionadas. El menú lo ejecuta en segundo plano cuando la última respuesta tiene más de 6 horas, así que pocas veces hace falta a mano. `-Offline` consulta solo los repositorios de las skills; `POLYMATE_NO_UPDATE_CHECK=1` evita que el menú lo ejecute. |
| `./poly.ps1 link` | Agrega el comando `poly` a tu PATH. Cada instalación ya lo hace cuando falta. Termina con código 3 cuando escribió el comando pero su carpeta no está en tu PATH, y muestra la línea que tienes que agregar. |
| `-Project <carpeta>` | Hace que `setup`, `models`, `install`, `doctor`, `list`, `skills` y `extras` trabajen sobre un proyecto en lugar de toda la máquina, por ejemplo `poly install -Project .` |
| `/refine <borrador>` | Dentro de Claude Code: reescribe un borrador en un prompt claro y estructurado y lo pone en el cuadro del prompt para que lo revises. El botón **✦ Refine prompt** sobre el cuadro hace lo mismo con lo que escribiste; **Undo** te devuelve el borrador. |

## Cómo está organizado

| Ruta | Contiene |
| --- | --- |
| `claude/` | Los archivos que se copian en `~/.claude`: las reglas propias de poly para `CLAUDE.md`, estilos de salida, temas, el comando `/rdd` y las skills que se mantienen aquí (los subagentes vienen de Gentle Shell y del instalador de Gentle AI). De `commands`, poly maneja solo `rdd.md`: tus propios comandos ahí nunca se nombran, se borran ni se exportan. `export` devuelve de `CLAUDE.md` solo las reglas propias de poly, nunca la parte de Gentle AI, y no toca los archivos del repositorio bajo `claude/` que ninguna entrada de `claudeFiles` cubre (como otros `commands`) |
| `manifest/settings.json` | Permisos, hooks, estilo de salida, plugins, marketplaces y opciones de plugins. `export` nunca trae aquí los hooks de Gentle AI (vienen de su instalador en cada instalación, con la ruta de esta máquina) |
| `manifest/models.json` | Presets de modelos para los subagentes y qué hace cada subagente |
| `manifest/mcp.json` | Servidores MCP. Los secretos nunca se guardan: los valores de `env` y `headers` quedan como `{{SECRET}}` |
| `manifest/skills.json` | Skills de terceros: repositorio, carpeta y commit fijado |
| `manifest/clones.json` | Marketplaces que se mantienen como clones locales de git |
| `manifest/tools.json` | Los programas que la configuración espera: cómo leer su versión, dónde se publica la más nueva y cómo actualizarlos |
| `install.ps1`, `install.sh`, `install.cmd` | Los instaladores de un solo paso |
| `locales/` | Traducciones del menú: `es.json` asocia cada texto en inglés con su versión en español |
| `tests/` | Los tests de Pester para `poly.ps1`, y `Compare-Output.ps1` |
| `poly.json` | Qué archivos y ajustes maneja poly, y las descripciones que muestra el menú |
| `poly.cache.json` | La última comprobación de actualizaciones (`check-updates`). Cualquier actualización desde el menú o la línea de comandos la borra, aunque falle a mitad de camino, porque algo pudo haber cambiado; solo la conserva una actualización de poly cuyo pull no puede ejecutarse. Después el menú vuelve a comprobar. No se incluye en el repositorio |
| `poly.local.json` | Tus elecciones del menú, y los plugins, servidores MCP y skills que instaló poly (`installed`; el primer registro también cuenta los que pide el repositorio y que ya estaban). No se incluye en el repositorio |

Los ajustes se combinan, no se reemplazan: poly solo toca las claves listadas en `poly.json` y conserva los plugins y marketplaces que la máquina tiene además de los del repositorio. Las rutas se guardan como `{{HOME}}` y `{{WORKSPACE}}`, así el repositorio funciona con cualquier nombre de usuario y carpeta.

poly no maneja credenciales, inicios de sesión, historial de sesiones ni el contenido del `settings.local.json` de un proyecto más allá de lo descrito arriba.

## Tests

Los tests ejecutan `poly.ps1` en un entorno aislado: una copia del repositorio, una carpeta de Claude Code simulada y un sustituto del comando `claude`, con un repositorio git local como origen de una skill del catálogo. Nunca usan la red ni tocan tu configuración. Necesitan [Pester](https://pester.dev) 5.5 o posterior:

```powershell
Install-Module Pester -Scope CurrentUser -MinimumVersion 5.5.0
```

```powershell
Invoke-Pester tests
```

GitHub Actions los ejecuta en cada push a `main` y en cada pull request, en Windows, Ubuntu y macOS (`.github/workflows/tests.yml`).

Para comprobar que un cambio deja los comandos existentes como estaban, `tests/Compare-Output.ps1` los ejecuta en un commit base y en tu copia de trabajo, cada uno en su propio entorno aislado, y muestra lo que difiere. Termina con código 1 cuando algo difiere:

```powershell
./tests/Compare-Output.ps1 -Base main
```

## Licencia

poly se publica bajo la [licencia MIT](LICENSE). Incluye material de terceros bajo sus propias licencias, listado en [NOTICE](NOTICE).
