<div align="center">
  <img src="packaging/icons/icon-512.png" width="160" alt="Emblema de llaves de Polymate">
</div>

<h1 align="center">Polymate</h1>

<p align="center"><a href="README.md">English</a> · <strong>Español</strong></p>

<p align="center"><strong>Un hogar de escritorio para agentes de programación con IA, con su propio kit adentro: configura Claude Code y mantenlo al día desde la misma ventana que tus agentes, terminales, archivos y vistas previas.</strong></p>

https://github.com/user-attachments/assets/d0983b5e-9054-4f1d-a82b-c5ab2751af4e

Polymate es un fork de [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), la aplicación de escritorio nativa en Rust + [GPUI](https://gpui.rs) para [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell). Conserva todo lo que hace esa aplicación, agrega Claude Code como motor de agentes e incluye el kit poly (`kit/`), la herramienta que configura Claude Code, con una pantalla dentro de la aplicación. No está afiliado a Gentleman Programming ni cuenta con su respaldo; [FORK.md](FORK.md) explica en qué se diferencia del original y cómo se incorporan sus cambios.

> [!IMPORTANT]
> **Por qué existe Polymate.** Una suscripción de Claude solo funciona dentro del `claude` de Anthropic: Anthropic no permite usar el plan desde otras herramientas, así que Gentle Shell (y la aplicación para la que se hizo) no puede usarlo. Polymate ejecuta el `claude` oficial, sin modificar, en sus propias pestañas de agente, junto a las de Gentle Shell. Tu plan de Claude y tus proveedores Copilot, ChatGPT u otros funcionan lado a lado en una sola ventana, cada uno con la herramienta que su proveedor permite.

## Qué agrega Polymate

Nada de esto está en gentle-shell-gpui:

| | Qué obtienes | Dónde |
| --- | --- | --- |
| 🤖 | **Claude Code como segundo motor.** Pestañas de agente de Claude con tu propia suscripción, junto a las de Gentle Shell; cada pestaña conserva su motor, guardado con el espacio de trabajo. | Menú de pestaña nueva › **Pestaña de agente de Claude** |
| 👤 | **Perfiles de Claude.** Cada uno con su propio inicio de sesión, skills, plugins, servidores MCP y conversaciones, así `~/.claude`, la terminal y Claude Code Desktop quedan como están. Cada espacio de trabajo elige su perfil (uno para Unity, otro para Unreal…). | Configuración › Agentes › Perfiles de Claude |
| 📥 | **Tus conversaciones de Claude Code, traídas.** Copiadas (nunca movidas) desde `~/.claude` y retomadas desde Sesiones. | Sesiones › Claude Code |
| 🧩 | **Paneles en las pestañas de Claude.** El mismo kanban, diagramas, tablas, formularios, gráficos y revisión de cambios que en las de Gentle Shell, a través de un pequeño servidor MCP que la aplicación pasa a cada pestaña (Node.js 22.6 o posterior). | Pídeselo al agente |
| 👥 | **Subagentes de Claude, en vivo.** Aparecen en el chip de Ayudantes y en el panel de Agentes, donde Detener los termina. | Agentes (⌘⇧A) |
| 🧰 | **El kit poly dentro de la aplicación.** Persona, nivel de detalle, permisos, plugins, skills y modelos de subagentes, instalados en **los dos** motores a la vez, con la salida a la vista mientras corre. | Configuración › Agentes › Kit |
| 🔌 | **Plugins de Claude por perfil.** Búscalos, instálalos, actívalos o desactívalos y quítalos desde la aplicación. | Configuración › Agentes › Plugins de Claude |
| 🛰️ | **Servidores MCP desde Configuración.** Los servidores de cada motor, uno por fila (sin mostrar secretos), y un formulario para agregar un comando o una URL a Gentle Shell o a un perfil de Claude, o quitar uno. | Configuración › Integraciones › Servidores MCP |
| 🦜 | **Poly, el asistente de ayuda.** Pregúntale cómo hacer algo en Polymate; lee la documentación y tu configuración y nunca cambia nada. | Paleta de comandos › Poly |
| 🗂️ | **Un espacio de trabajo, varios repositorios.** Abre una pestaña en cualquier carpeta del espacio de trabajo; Cambios, Ramas y el pie siguen al repositorio de esa pestaña. | Barra de archivos › clic derecho en una carpeta |
| 🖥️ | **Su propio servidor y su propio aspecto.** `polymate-server` nunca comparte estado con un Gentle Shell Desktop instalado, y el tema Matrix es el predeterminado. | Configuración › Acceso remoto, Apariencia |

Todo lo demás, desde las pestañas de agente, los espacios de trabajo y los agentes que siguen trabajando con la ventana cerrada (`polymate-server`, [docs/remote.md](docs/remote.md)) hasta la UI generativa, la música y el navegador integrado, viene del original: la [guía de funciones](docs/features.md) lo describe, [docs/upstream-README.md](docs/upstream-README.md) es el README original y [docs/gentle-parity.md](docs/gentle-parity.md) lista lo que hace Gentle Shell y qué de eso tienen las pestañas de Claude Code. [FORK.md](FORK.md) lista cada lugar donde el fork difiere del original.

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
