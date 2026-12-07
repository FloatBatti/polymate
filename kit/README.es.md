# float-ai

[![tests](https://img.shields.io/github/actions/workflow/status/FloatBatti/float-ai/tests.yml?branch=main&label=tests&logo=github)](https://github.com/FloatBatti/float-ai/actions/workflows/tests.yml)
[![license](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![PowerShell](https://img.shields.io/badge/PowerShell-7.5%2B-blue?logo=powershell&logoColor=white)](https://learn.microsoft.com/powershell/scripting/install/installing-powershell)

[Read in English](README.md)

**Una configuración de Claude Code que puedes llevar a cualquier lado.** float-ai guarda en un repositorio git todo lo que hace que Claude Code trabaje como te gusta (instrucciones, flujo de trabajo, subagentes, skills, plugins, mods, servidores MCP, ajustes) y lo instala en cualquier máquina con un solo comando.

Son archivos de texto y un script de PowerShell, solo para Claude Code: no hay binario que instalar ni hooks en segundo plano. Está inspirado en [gentle-ai](https://github.com/Gentleman-Programming/gentle-ai), con el que no tiene relación oficial; [NOTICE](NOTICE) detalla el material que reutiliza.

## Qué incluye

- **Un flujo de trabajo en `CLAUDE.md`.** ODD dimensiona cada tarea, registra las grandes en un documento por funcionalidad, trabaja con los tests primero y cierra cada cambio con una línea de riesgo (Risk). Cuando un cambio toca algo delicado (datos, seguridad, contratos que usan otros, concurrencia, entrega), una revisión ciega de dos jueces lo controla antes de publicarlo.
- **Subagentes con el modelo que elijas.** Un explorador, un ejecutor y un verificador para ODD, y dos jueces y un corrector para la revisión. Elige un preset (equilibrado, rendimiento, económico) o un modelo y un nivel de esfuerzo por agente desde el menú.
- **Tus skills, plugins y mods, reproducibles.** Las skills escritas aquí se guardan en el repositorio. Las skills de terceros se instalan desde sus propios repositorios en un commit fijo, así que solo cambian cuando las actualizas. Los plugins y los marketplaces figuran en un manifiesto.
- **`/inventory`**, un mod que lista todos tus mods, plugins y skills, explica cualquiera de ellos con Haiku, muestra versiones, y busca y aplica actualizaciones de skills.
- **prompt-polish**, un mod con un botón **✦ Refine prompt** sobre el cuadro del prompt (y `/refine`) que reescribe un borrador en un prompt claro y estructurado antes de enviarlo, con opción de deshacer (**Undo**).
- **Copias de seguridad y simulación.** Nada se sobrescribe sin hacer antes una copia, y cada cambio se puede previsualizar. float-ai conserva sus 10 copias más recientes y la primera, la de su primera ejecución: los archivos que esa ejecución cambió, tal como estaban antes.

## Cómo funciona el flujo de trabajo: ODD y RDD

Las dos ideas vienen de [gentle-ai](https://github.com/Gentleman-Programming/gentle-ai), creado por Alan Buscaglia ([Gentleman Programming](https://github.com/Gentleman-Programming)). float-ai mantiene su flujo de trabajo en `CLAUDE.md` y adapta su revisión a los subagentes de Claude Code.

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

RDD es la revisión de gentle-ai para un cambio terminado. Congela el cambio exacto antes de que nadie lo lea, decide qué tan a fondo revisarlo según su riesgo, admite una sola corrección acotada y nunca hace commit, push ni abre un pull request por ti. gentle-ai lo ejecuta con su propio programa; float-ai no tiene programa, así que conserva la idea como la skill **Judgment Day**:

- **Cuándo:** la línea de riesgo del cambio nombra un punto de alto riesgo (datos, seguridad, contratos que usan otros, concurrencia, entrega, o que nada detectaría una regresión), o pides una revisión. Di "review off" para omitirla durante el resto de la sesión.
- **Cómo:** primero se congela el cambio: float-ai extrae su commit en un worktree temporal de git, así nada de lo que tú u otra sesión editen mientras tanto llega a la revisión. Después, dos jueces ciegos leen esa copia, cada uno por su cuenta, con las cuatro lentes de RDD: riesgo, resiliencia, legibilidad y confiabilidad. Solo se corrigen los problemas críticos que confirman los dos jueces, después de preguntarte, en un máximo de dos rondas.
- **Resultado:** APPROVED o ESCALATED. Es información, no un permiso: el commit, el push y el merge siguen siendo decisión tuya.

Comparado con el RDD de gentle-ai, Judgment Day no tiene un nivel intermedio con una sola lente (un cambio recibe la revisión completa o ninguna), congela el cambio con git en lugar de con un programa propio, y admite dos rondas de corrección en lugar de una.

## Primeros pasos

Necesitas [Claude Code](https://code.claude.com/docs/en/setup). El instalador comprueba que tengas git y PowerShell 7.5 o posterior, y en Windows ofrece instalarlos.

**Windows**: ejecuta esto en PowerShell, o descarga [`install.cmd`](install.cmd) y haz doble clic:

```powershell
irm https://raw.githubusercontent.com/FloatBatti/float-ai/main/install.ps1 | iex
```

**macOS y Linux:**

```bash
curl -fsSL https://raw.githubusercontent.com/FloatBatti/float-ai/main/install.sh | bash
```

El instalador clona float-ai en `~/float-ai` (define `FLOAT_AI_HOME` para elegir otra carpeta), agrega el comando `float-ai` a tu PATH y abre el menú. Vuelve a ejecutarlo cuando quieras para actualizar. Para hacerlo a mano:

```powershell
git clone https://github.com/FloatBatti/float-ai
cd float-ai
./float.ps1
```

Cada instalación agrega el comando `float-ai` a tu PATH si falta, sin importar cómo obtuviste float-ai.

`float-ai` abre el menú desde cualquier carpeta. Los menús están en inglés o en español: la primera vez eliges uno, y **Idioma / Language** en el menú lo cambia. La consola dibuja en color verdadero; define `NO_COLOR=1` para texto plano. **Configurar** te guía por nueve pasos con las flechas, la barra espaciadora y Enter:

1. **Dónde:** de forma global, para todos los proyectos de esta máquina (`~/.claude`), o solo para el proyecto de la carpeta actual (su carpeta `.claude` y `.mcp.json`, que puedes incluir en el repositorio para que tu equipo tenga la misma configuración).
2. **Persona:** Gentleman (mentor cálido, español rioplatense), Neutral (el mismo mentor, con voz neutra) o ninguna.
3. **Respuestas:** concisas (sin preámbulo ni resúmenes), normales o detalladas.
4. **Componentes:** el flujo de trabajo, los temas y cada servidor MCP (memoria Engram, CodeGraph, Context7...).
5. **Permisos:** preguntar antes de usar herramientas, o usarlas sin preguntar.
6. **Plugins y mods** para instalar.
7. **Skills** para instalar.
8. **Modelos de los subagentes:** un preset (equilibrado, rendimiento, económico) o un modelo y un nivel de esfuerzo por agente. Cada pantalla explica qué hace el agente, para que sepas dónde conviene un modelo potente.
9. **Resumen:** instalar ahora, previsualizar lo que cambiaría o solo guardar las elecciones.

Tus elecciones se guardan en `float.local.json` (en un proyecto, en su `.claude/float.local.json`). Sin ese archivo, `install` instala todo lo del repositorio. Reinicia Claude Code después de instalar.

**Tus propias reglas en `CLAUDE.md` están a salvo.** float-ai guarda sus reglas entre `<!-- float:start -->` y `<!-- float:end -->` y solo reemplaza esa sección; escribe tus reglas fuera de ella. Si ya tenías un `CLAUDE.md`, la primera instalación pone la sección de float-ai arriba y deja tu texto debajo (además, una copia del archivo va a las copias de seguridad). `doctor` y `export` miran solo la sección de float-ai, así que tus reglas nunca llegan al repositorio.

Una configuración de proyecto deja fuera lo que Claude Code lee solo de tu carpeta de usuario (temas y opciones de plugins) y las preferencias personales, como tu modelo predeterminado. Su `.claude/settings.json` está pensado para incluirse en el repositorio, así que contiene solo lo que es seguro compartir (permisos sin el modo de permisos, hooks, y plugins de marketplaces de GitHub o git). Tu estilo de salida, tu modo de permisos y los plugins de marketplaces en carpetas locales van a `.claude/settings.local.json`, que Claude Code deja fuera de git (float-ai también agrega ese archivo y `.claude/float.local.json` al `.git/info/exclude` del repositorio cuando todavía no se ignoran; tu `.gitignore` nunca se edita). En `settings.local.json` float-ai solo maneja `permissions.defaultMode`: tus propias entradas de allow y deny se mantienen. Tu carpeta personal nunca se trata como un proyecto: abre float-ai dentro de la carpeta de un proyecto para configurarlo.

Este repositorio también es mi propia configuración: haz un fork para cambiar los valores predeterminados, el catálogo de plugins y skills, o el flujo de trabajo.

## Comandos

| Comando | Qué hace |
| --- | --- |
| `float-ai` o `./float.ps1` | Abre el menú: configurar, cambiar modelos, actualizar float-ai, sus herramientas o sus skills, quitar lo que no maneja, revisar, listar, ver las copias de seguridad y optimizar tu `CLAUDE.md`, y cambiar entre la configuración global y la de este proyecto. Su encabezado muestra la rama y el commit de float-ai, el alcance y si float-ai está al día; una ★ marca float-ai, las herramientas o las skills cuando hay algo más nuevo, según una comprobación que el menú ejecuta en segundo plano (`check-updates`). |
| `float-ai setup` | Va directo a los nueve pasos de configuración. |
| `float-ai upgrade` | Actualiza float-ai (`git pull`) y lo reinstala con tus elecciones. También está en el menú como **Actualizar float-ai**. |
| `./float.ps1 models` | Cambia los modelos de los subagentes: un preset, o un modelo y un nivel de esfuerzo por agente. |
| `./float.ps1 install` | Hace que esta máquina coincida con tus elecciones, sin el menú. Copia cada archivo que reemplaza en `~/.claude/backups/` y conserva ahí las 10 copias de float-ai más recientes y la primera. Señala los plugins, servidores MCP y skills que instaló y que el repositorio ya no lista (`doctor` los cuenta como diferencias). `-DryRun` lo previsualiza; `-Prune` además borra los archivos manejados que el repositorio ya no tiene y quita esos plugins, servidores y skills, después de una copia de seguridad; `-SkipPlugins` no toca los plugins. En una terminal, install dibuja una sola pantalla que se actualiza (una barra con el porcentaje, cada sección con su estado y las últimas líneas de lo que hizo) y termina con un recuadro que cuenta lo que cambió, lista cada aviso e indica dónde están las copias de seguridad y el registro completo (`~/.claude/float-ai-install.log`, que solo puede leer tu usuario; los secretos de MCP se ocultan ahí y en pantalla); cuando su salida va a un archivo o a otro programa, muestra el listado de siempre, y `FLOAT_PLAIN=1` lo muestra siempre. Las carpetas de skills que float-ai no instaló, como las tuyas, nunca se borran: `float-ai extras` lista las que tienen un `SKILL.md` y no toca las carpetas sin él. Si `-Prune` no puede quitar una skill o un plugin, install dice por qué, sigue con el resto y termina con código 1. |
| `float-ai backups` | Lista las carpetas de copias de seguridad de float-ai, de la más reciente a la más antigua, con la ruta completa de cada archivo `.md` que contienen (`CLAUDE.md`, estilos de salida, agentes, skills), y marca la primera, que siempre se conserva. También está en el menú, en **CLAUDE.md y copias de seguridad**. |
| `float-ai optimize` | Le pide a Claude (`claude -p`) que diga tu parte de `CLAUDE.md` en menos palabras y que nombre las reglas que contradicen las de float-ai. **Usa el consumo de tu cuenta de Claude**, y lo avisa antes de llamar a Claude. Muestra los cambios en orden y reemplaza tu parte solo si respondes `y`, después de una copia de seguridad; la sección de float-ai nunca cambia. Claude se ejecuta sin herramientas ni servidores MCP, así que solo puede responder. `-DryRun` no llama a nada. También está en el menú, en **CLAUDE.md y copias de seguridad**. |
| `./float.ps1 doctor` | Informa qué difiere entre tus elecciones y esta máquina: archivos, ajustes, servidores MCP, modelos de los subagentes, plugins y herramientas que faltan. No cambia nada. |
| `./float.ps1 export` | Trae los cambios de esta máquina de vuelta al repositorio; tus elecciones personales (persona, largo de las respuestas, modo de permisos, modelos, elementos deseleccionados) quedan fuera. Revisa con `git diff` y haz commit. |
| `./float.ps1 list` | Lista todo lo que maneja float-ai y si está instalado aquí. |
| `float-ai tools` | Muestra la versión de cada programa que usa la configuración (Claude Code, CodeGraph, Engram, git, Node.js) y si hay una más nueva. `float-ai tools codegraph` lo actualiza. También está en el menú como **Actualizar herramientas**, donde marcas cuáles actualizar. |
| `float-ai skills` | Muestra cada skill de terceros seleccionada: el commit instalado y si su repositorio tiene uno más nuevo. `float-ai skills archify` instala el commit más nuevo solo para esta máquina: queda guardado en `float.local.json`, así `manifest/skills.json` y tu carpeta de float-ai quedan limpios, hasta que float-ai fije otro commit. También está en el menú como **Actualizar skills**. |
| `float-ai extras` | Lista los plugins, servidores MCP y skills (carpetas con un `SKILL.md`) de esta máquina que float-ai no maneja (igual ocupan contexto en cada sesión). `float-ai extras higgsfield skill:mi-skill` los quita: los plugins se desinstalan conservando sus datos, los servidores MCP se quitan después de copiar su archivo y las carpetas de skills se mueven a las copias de seguridad. Lo que se quita también sale del registro de lo que instaló float-ai, así que una carpeta que crees después con ese nombre es tuya y nunca se borra. Un nombre que existe en dos tipos necesita su tipo (`mcp:`, `plugin:`, `skill:`), contando lo que maneja float-ai; los nombres que difieren solo en mayúsculas necesitan el exacto, y cuando float-ai maneja ese nombre (en el tipo escrito, o en cualquier tipo si no se escribió ninguno), el sobrante se quita solo con su propio nombre exacto. Las carpetas de la lista `exclude` de `float.json` y las skills que sincroniza la app nunca se listan. `doctor` también los muestra, sin contarlos como diferencias. También está en el menú como **Quitar sobrantes**, donde nada está marcado hasta que lo marques. |
| `./float.ps1 update` | Para quienes mantienen float-ai: mueve los commits fijados en `manifest/skills.json` al más nuevo de cada repositorio y los instala. Revisa con `git diff` y haz commit. |
| `float-ai check-updates` | Guarda en `float.cache.json` qué tiene algo más nuevo entre float-ai, sus herramientas y las skills seleccionadas. El menú lo ejecuta en segundo plano cuando la última respuesta tiene más de 6 horas, así que pocas veces hace falta a mano. `-Offline` consulta solo los repositorios de las skills; `FLOAT_NO_UPDATE_CHECK=1` evita que el menú lo ejecute. |
| `./float.ps1 link` | Agrega el comando `float-ai` a tu PATH. Cada instalación ya lo hace cuando falta. Termina con código 3 cuando escribió el comando pero su carpeta no está en tu PATH, y muestra la línea que tienes que agregar. |
| `-Project <carpeta>` | Hace que `setup`, `models`, `install`, `doctor`, `list`, `skills` y `extras` trabajen sobre un proyecto en lugar de toda la máquina, por ejemplo `float-ai install -Project .` |
| `/inventory` | Dentro de Claude Code: recorre tus mods, plugins y skills, mira sus versiones, pregúntale a Haiku qué hace uno, y busca y aplica actualizaciones de skills. Teclas: `m` `p` `s` cambian de pestaña, `c` busca actualizaciones, `u` actualiza, `e` explica, `b` vuelve atrás. |
| `/refine <borrador>` | Dentro de Claude Code: reescribe un borrador en un prompt claro y estructurado y lo pone en el cuadro del prompt para que lo revises. El botón **✦ Refine prompt** sobre el cuadro hace lo mismo con lo que escribiste; **Undo** te devuelve el borrador. |

## Cómo está organizado

| Ruta | Contiene |
| --- | --- |
| `claude/` | Los archivos que se copian en `~/.claude`: `CLAUDE.md`, estilos de salida, temas, subagentes y las skills que se mantienen aquí |
| `manifest/settings.json` | Permisos, hooks, estilo de salida, plugins, marketplaces y opciones de plugins |
| `manifest/models.json` | Presets de modelos para los subagentes y qué hace cada subagente; los archivos de agentes del repositorio usan el preset predeterminado |
| `manifest/mcp.json` | Servidores MCP. Los secretos nunca se guardan: los valores de `env` y `headers` quedan como `{{SECRET}}` |
| `manifest/skills.json` | Skills de terceros: repositorio, carpeta y commit fijado |
| `manifest/clones.json` | Marketplaces que se mantienen como clones locales de git |
| `manifest/tools.json` | Los programas que la configuración espera: cómo leer su versión, dónde se publica la más nueva y cómo actualizarlos |
| `install.ps1`, `install.sh`, `install.cmd` | Los instaladores de un solo paso |
| `mods/` | Un marketplace de plugins con los mods hechos aquí: `inventory` y `prompt-polish` |
| `locales/` | Traducciones del menú: `es.json` asocia cada texto en inglés con su versión en español |
| `tests/` | Los tests de Pester para `float.ps1`, y `Compare-Output.ps1` |
| `float.json` | Qué archivos y ajustes maneja float-ai, y las descripciones que muestra el menú |
| `float.cache.json` | La última comprobación de actualizaciones (`check-updates`). Cualquier actualización desde el menú o la línea de comandos la borra, aunque falle a mitad de camino, porque algo pudo haber cambiado; solo la conserva una actualización de float-ai cuyo pull no puede ejecutarse. Después el menú vuelve a comprobar. No se incluye en el repositorio |
| `float.local.json` | Tus elecciones del menú, y los plugins, servidores MCP y skills que instaló float-ai (`installed`; el primer registro también cuenta los que pide el repositorio y que ya estaban). No se incluye en el repositorio |

Los ajustes se combinan, no se reemplazan: float-ai solo toca las claves listadas en `float.json` y conserva los plugins y marketplaces que la máquina tiene además de los del repositorio. Las rutas se guardan como `{{HOME}}` y `{{WORKSPACE}}`, así el repositorio funciona con cualquier nombre de usuario y carpeta.

float-ai no maneja credenciales, inicios de sesión, historial de sesiones ni el contenido del `settings.local.json` de un proyecto más allá de lo descrito arriba.

## Tests

Los tests ejecutan `float.ps1` en un entorno aislado: una copia del repositorio, una carpeta de Claude Code simulada y un sustituto del comando `claude`, con un repositorio git local como origen de una skill del catálogo. Nunca usan la red ni tocan tu configuración. Necesitan [Pester](https://pester.dev) 5.5 o posterior:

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

float-ai se publica bajo la [licencia MIT](LICENSE). Incluye material de terceros bajo sus propias licencias, listado en [NOTICE](NOTICE).
