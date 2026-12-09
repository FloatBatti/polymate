<div align="center">
  <img src="packaging/icons/icon-512.png" width="160" alt="Emblema de llaves de Polymate">
</div>

<h1 align="center">Polymate</h1>

<p align="center"><a href="README.md">English</a> · <strong>Español</strong></p>

<p align="center"><strong>Un hogar de escritorio para agentes de programación con IA, con su propio kit adentro: configura Claude Code y mantenlo al día desde la misma ventana que tus agentes, terminales, archivos y vistas previas.</strong></p>

<p align="center">
  <a href="docs/media/polymate.mp4"><img src="docs/media/polymate.jpg" width="820" alt="Polymate en 48 segundos: mira el video"></a>
  <br><a href="docs/media/polymate.mp4">▶ Mira Polymate en 48 segundos</a>
</p>

Polymate es un fork de [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), la aplicación de escritorio nativa en Rust + [GPUI](https://gpui.rs) para [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell). Conserva todo lo que hace esa aplicación, agrega Claude Code como motor de agentes e incluye el kit poly (`kit/`), la herramienta que configura Claude Code, con una pantalla dentro de la aplicación. No está afiliado a Gentleman Programming ni cuenta con su respaldo; [FORK.md](FORK.md) explica en qué se diferencia del original y cómo se incorporan sus cambios.

## Qué agrega

- **Dos motores, una aplicación**: cada pestaña de agente funciona con Gentle Shell (Copilot, ChatGPT y cada proveedor en el que inicia sesión) o con Claude Code (tu propia suscripción de Claude, sobre `claude -p` sin modificar). El menú de pestaña nueva ofrece ambas (**Pestaña de agente** y **Pestaña de agente de Claude**); una pestaña nueva abierta con el teclado toma el motor de la pestaña activa, y cada pestaña conserva el suyo, guardado con el espacio de trabajo. `POLYMATE_ENGINE=claude` hace que las pestañas sin otra referencia (la primera, el agente de un canvas) empiecen con Claude Code. La lista de instalación muestra Claude Code y su cuenta como opcionales, después del proveedor de modelos: nunca se eligen por ti. Todo lo que la aplicación inicia para Claude Code (pestañas de agente, la comprobación de sesión, la terminal de instalación) y cada ejecución del kit, sea cual sea el motor, usan el perfil de Claude propio de la aplicación, `<carpeta de datos>/polymate/profiles/default/` (`CLAUDE_CONFIG_DIR` y `POLYMATE_STATE_DIR`): con su propia sesión, skills, plugins, servidores MCP y conversaciones, de modo que `~/.claude`, la terminal y Claude Code Desktop quedan como están. Las conversaciones que ya tienes allí se pueden traer (se copian, nunca se mueven) desde Sesiones › Claude Code o Perfiles de Claude, y retomar desde Sesiones. Se pueden crear más perfiles (por ejemplo, uno preparado para Unity y otro para Unreal) en Configuración › Agentes › Perfiles de Claude, cada uno con su propia sesión, y cada espacio de trabajo elige desde su menú (clic derecho) el que usan sus agentes. Desde una pestaña de agente de Claude, Proveedores y `/login` abren Perfiles de Claude, y las pantallas propias de Gentle Shell (Gentle Tower, sus perfiles de modelos) indican que son de Gentle Shell; Configuración › General muestra la tarjeta de Gentle Shell y la de Claude Code (el `claude` que ejecuta la aplicación, su versión y la carpeta de perfiles), y el resto de las páginas se mantiene, Perfiles de Claude incluida. Las pestañas de Claude Code tienen los mismos paneles que las de Gentle Shell (`gentle_ui`: kanban, diagramas, tablas, formularios, listas de verificación, gráficos, revisión y los demás) a través de un pequeño servidor MCP que la aplicación le pasa a cada pestaña, que necesita Node.js 22.6 o posterior, y sus subagentes aparecen en el indicador Ayudantes y en el panel Agentes, donde Detener los termina.
- **Agentes que sobreviven a la ventana** (del original): los agentes de Gentle Shell de esta computadora se ejecutan en `polymate-server`, así que siguen trabajando con la aplicación cerrada, y otras máquinas y tu teléfono pueden acceder a ellos (Configuración › Acceso remoto, [docs/remote.md](docs/remote.md)). Las pestañas de Claude Code se ejecutan desde la aplicación en esta computadora.
- **El kit poly dentro de la aplicación** (Configuración › Agentes › Kit): elige tu persona, el nivel de detalle, los permisos, los plugins, las skills y los modelos de los subagentes; después instala, comprueba y actualiza, con la salida visible mientras se ejecuta. El kit configura ambos motores: la versión propia de Gentle Shell de sus skills y los agentes de Judgment Day van al perfil de Claude, y las skills del catálogo (entre ellas los diagramas C4 mediante `architecture-docs`) y los servidores MCP también van a Gentle Shell. La pantalla ejecuta `kit/poly.ps1 api` y lee sus eventos JSON, así que la aplicación y el menú de terminal del kit (`poly`) siempre coinciden. La guía del kit es [kit/README.es.md](kit/README.es.md).

Todo lo demás, desde las pestañas de agente y los espacios de trabajo hasta la UI generativa, la música y el navegador integrado, viene del original: la [guía de funciones](docs/features.md) lo describe y [docs/upstream-README.md](docs/upstream-README.md) es el README original. [docs/gentle-parity.md](docs/gentle-parity.md) enumera lo que hace Gentle Shell y qué parte reciben las pestañas de Claude Code. Estos documentos están en inglés.

## Dos motores: qué tiene cada pestaña

Claude Code es un motor aparte, no un proveedor de Gentle Shell, porque una suscripción de Claude solo funciona en el `claude` de Anthropic: Anthropic no permite usar su plan desde otras herramientas, así que Gentle Shell no puede usarla. Polymate ejecuta Claude Code por su cuenta, en sus propias pestañas, junto a las de Gentle Shell. Cada pestaña conserva el motor con el que se abrió (**Pestaña de agente** o **Pestaña de agente de Claude** en el menú de pestaña nueva), y la mayor parte de la app funciona igual en ambas, pero algunas cosas son de un solo motor. Lo que configures en un motor no aparece en el otro:

| | Pestañas de Gentle Shell | Pestañas de Claude Code |
| --- | --- | --- |
| Modelos | Copilot, ChatGPT y cada proveedor en el que Gentle Shell inicia sesión | Tu suscripción de Claude |
| Inicio de sesión | Proveedores | Configuración › Agentes › Perfiles de Claude |
| Skills, plugins, MCP y ajustes | El home de Gentle Shell, más el `.pi/` del proyecto | El perfil de Claude del espacio de trabajo, más el `.claude/` del repositorio |
| Comandos `/` | Los de Gentle Shell (`/gentle:…`) | Los de Claude Code, más `/mode`, `/music`, `/voice` y `/tower` de la app; un comando `/gentle:…` avisa que es de Gentle Shell en lugar de ejecutarse |
| Modelo y esfuerzo por agente | Los perfiles de modelo de Gentle Shell (`/gentle:profiles`) | Los modelos de subagentes del kit (Configuración › Agentes › Kit); los selectores de modelo y esfuerzo de la pestaña fijan los del agente principal |
| Con la app cerrada | Los agentes siguen trabajando en `polymate-server` | Las pestañas se detienen y retoman su conversación cuando la app vuelve a abrirse |
| Otras máquinas y tu teléfono | Sí (Configuración › Acceso remoto) | No: solo esta computadora |

Los dos motores tienen el chat, los paneles, los ayudantes y subagentes, el dictado por voz, el reproductor de música, Gentle Tower y, alrededor, los espacios de trabajo, archivos, terminales y el navegador. El kit poly (Configuración › Agentes › Kit) instala sus skills y ajustes en los dos motores a la vez, así que una skill que agregas con él está en ambos. Una skill que agregas a mano queda en un solo motor. En cada pestaña, el menú `/` muestra las skills que ese motor puede usar en esa carpeta y de dónde viene cada una. [docs/gentle-parity.md](docs/gentle-parity.md) enumera una por una las funciones de Gentle Shell y cuáles reciben las pestañas de Claude Code (en inglés).

## Paneles y plantillas de UI

Los agentes pueden responder con un panel interactivo en lugar de texto: un diagrama, un tablero kanban, una lista de verificación, una tabla, un formulario, un gráfico, un diagrama de secuencia, un modelo de datos (ERD), una máquina de estados, una línea de tiempo, una revisión de cambios o una pequeña página html. No los abres tú, como abres el Canvas: se los pides al agente ("muéstrame un tablero kanban para la función de inicio de sesión", "dibuja la arquitectura como un diagrama") y él elige el tipo. En el modo Proactiva (Configuración › Agent UI) también muestra uno por su cuenta cuando un panel lo explica mejor que el texto.

Un panel funciona en los dos sentidos. Mueve tarjetas, marca elementos, edita celdas o completa un formulario; tus ediciones se acumulan como cambios, y **Enviar al agente** (con una nota opcional) le dice al agente exactamente qué cambió, para que continúe desde tu versión. La barra de herramientas del panel también tiene:

- **Fijar**: mantiene el panel en un panel lateral de la pestaña mientras te desplazas, y sigue actualizándose en vivo.
- **Ampliar**, **Deshacer** y **+** (agrega una tarjeta, una fila o un elemento).
- **Exportar**: cópialo o guárdalo (Markdown, CSV, Mermaid, PNG…), pídele al agente que lo agregue a la documentación, o **Guardar como plantilla**.

Las **plantillas de UI** te permiten reutilizar en otra conversación un panel que ya armaste. No hay plantillas incluidas: la lista solo tiene los paneles que guardaste.

1. Pídele un panel al agente y dale la forma que quieras.
2. En su barra de herramientas, abre **Exportar › Guardar como plantilla**. Se guarda con el título del panel (un aviso indica cuál).
3. En cualquier pestaña de agente, escribe `/ui-template <nombre>` (por ejemplo `/ui-template Login feature`; el nombre no distingue mayúsculas) para insertarla. El agente la ve y puede seguir trabajando con ella.
4. `/ui-template` sin nombre abre el administrador de plantillas, donde las insertas, les cambias el nombre o las eliminas.

Las plantillas se guardan en la carpeta de datos de la aplicación (`genui-templates`) y funcionan en todas las pestañas de agente, también con Agent UI en Apagada. En las pestañas de Claude Code la herramienta de paneles se llama `mcp__polymate__ui` y necesita Node.js 22.6 o posterior; en las pestañas de Gentle Shell se llama `gentle_ui`.

## Compilar desde el código fuente

Necesitas Rust 1.88 o posterior, Claude Code o Gentle Shell (con Node.js) para las pestañas de agente, y PowerShell 7 para el kit ([requisitos](docs/install.md#requirements)).

```bash
git clone https://github.com/FloatBatti/polymate.git
cd polymate
cargo run --release -- .
```

`.` abre la carpeta actual como espacio de trabajo. `POLYMATE_DATA_DIR=<carpeta>` ejecuta una copia aparte con sus propios espacios de trabajo y configuración.

## Íconos

Los íconos se generan a partir del emblema de `crates/app/src/shared/banner.rs`: ejecuta `python packaging/icons/generate.py` y luego `python packaging/icons/render.py` (necesita Pillow) en cualquier sistema, o `packaging/icons/generate.sh` en macOS.

<a id="license"></a>

## Créditos y licencia

MIT, consulta [LICENSE](LICENSE). La aplicación original es obra de los colaboradores de gentle-shell-gpui que figuran en [CREDITS.md](CREDITS.md); la página Acerca de de la aplicación muestra la misma lista.

> **Aviso de marcas:** Los nombres gentle-shell™ y gentle-pi™ y los logotipos asociados son marcas de Alan Buscaglia. La licencia MIT se aplica al código; no permite dar a entender respaldo ni afiliación oficial. Consulta el [TRADEMARKS.md](https://github.com/Gentleman-Programming/gentle-shell/blob/main/TRADEMARKS.md) de Gentle Shell.
