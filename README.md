# kuro

Editor de texto minimalista en terminal escrito en **Rust**, con la navegación ágil de Vim pero diseñado para ser **mucho más directo y fácil de usar**: pasa de revisar código a escribir en una sola tecla, guarda al instante con `Ctrl+S` sin salir de escribir y disfruta del tema **Tokyo Night** de fábrica.

No busca ser un clon pesado de Vim ni un IDE complejo: se enfoca exclusivamente en **edición rápida UTF-8**, **resaltado de sintaxis moderno** y **búsqueda instantánea de archivos del proyecto**.

---

## Características principales

- **De revisar a escribir sin fricción**:
  - En modo `Normal` (cursor en bloque `█`) entras a escribir (`Insert`, cursor en barra `▏`) con `i`, `a`, `I`, `A`, `o` u `O`.
  - `$` y `End` posicionan el cursor al final real de la línea (así `$` + `i` escribe al final sin sorpresas).
  - Soporte nativo para combinaciones `AltGr` en Windows (imprescindible en teclados en español para `{`, `}`, `[`, `]`, `@`, `\`, `~`).
- **Guardado instantáneo y atómico (`Ctrl+S`)**:
  - Guarda en cualquier momento tanto desde `Normal` como directamente dentro de `Insert`, sin comandos `:w`.
  - Si abriste un buffer nuevo sin ruta, `Ctrl+S` despliega `GUARDAR COMO` en la barra inferior para nombrarlo al vuelo.
  - Escritura atómica mediante archivo temporal `.kuro_tmp_<pid>` + `sync_all` + `rename`, respetando permisos de solo lectura.
- **Tema Tokyo Night integrado**:
  - Paleta `tokyonight-night` aplicada tanto a la interfaz (`#1a1b26` / `#16161e` / `#7aa2f7`) como al resaltado de código.
- **JavaScript, TypeScript, JSX/TSX y Rust listos de fábrica**:
  - Gramática dedicada para `.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.mts`, `.cts` y `.tsx` (`interface`, `type`, `enum`, modificadores TS, decoradores `@`, *template literals* `` `${...}` ``, etiquetas JSX/TSX), además de Rust, JSON, TOML, Markdown, HTML, CSS, Python, Go, C/C++ y más.
- **Buscador de archivos del proyecto (`Ctrl+P`)**:
  - Filtrado *fuzzy* instantáneo que respeta `.gitignore` y excluye automáticamente `.git/` y `target/`.
- **Iconos para `JetBrainsMono Nerd Font`**:
  - Iconos automáticos por lenguaje en la barra de estado y en el selector `Ctrl+P`.

---

## Instalación (comando global `kuro`)

Requisitos: **Rust** (`1.75+`, edición 2021) y `cargo`.

```bash
git clone https://github.com/edwinaviladev/kuro.git
cd kuro
cargo install --path .
```

Esto instala el binario `kuro` en `~/.cargo/bin` (incluido en el `PATH` de Cargo), por lo que puedes abrirlo desde **cualquier carpeta** directamente con:

```bash
kuro                  # Abre kuro en el directorio actual
kuro src/main.rs      # Abre un archivo existente
kuro app.tsx          # Crea o edita un archivo nuevo
kuro --version        # Muestra la versión instalada
```

---

## Fuente recomendada: `JetBrainsMono Nerd Font`

En aplicaciones TUI, la fuente tipográfica la renderiza tu emulador de terminal. Activa **`JetBrainsMono Nerd Font`** para visualizar con nitidez tanto el código como los iconos de lenguaje:

- **Windows Terminal** (`settings.json` → `profiles.defaults`):
  ```json
  "font": { "face": "JetBrainsMono Nerd Font", "size": 12 }
  ```
- **WezTerm** (`.wezterm.lua`):
  ```lua
  config.font = wezterm.font("JetBrainsMono Nerd Font")
  ```
- **VS Code / Antigravity** (`settings.json`):
  ```json
  "terminal.integrated.fontFamily": "'JetBrainsMono Nerd Font', monospace"
  ```

*(Nota en Linux/macOS: si tu terminal bloquea `Ctrl+S` por control de flujo XON/XOFF, añade `stty -ixon` a tu shell).*

---

## Atajos de teclado

### Modo Normal (Revisión)

| Atajo | Acción |
| :--- | :--- |
| `h j k l` / Flechas | Mover el cursor |
| `w` / `b` | Saltar a la siguiente / anterior palabra |
| `0` / `Home` / `^` | Ir a columna 0 / primer carácter no blanco |
| `$` / `End` | Ir al final de la línea |
| `g` / `G` | Ir al inicio / final del archivo |
| `PageUp` / `PageDown` (`Ctrl+U` / `Ctrl+D`) | Desplazamiento vertical rápido |
| `i` / `a` | Escribir en el cursor / después del cursor |
| `I` / `A` | Escribir al inicio útil / al final de la línea |
| `o` / `O` | Abrir línea nueva abajo / arriba y empezar a escribir |
| `x` / `Supr` | Borrar carácter bajo el cursor |
| `dd` | Borrar la línea actual |
| `u` / `Ctrl+R` | Deshacer / rehacer (historial de hasta 200 pasos) |
| `Ctrl+P` | Abrir buscador de archivos del proyecto |
| `/` | Buscar texto dentro del archivo actual |
| `n` / `N` | Saltar a la siguiente / anterior coincidencia |
| `Ctrl+S` | Guardar archivo al instante |
| `?` | Mostrar / ocultar ayuda rápida en pantalla |
| `q` | Salir (si hay cambios sin guardar, pide confirmación con `q`, `y` o `!`) |

### Modo Insert y Overlays (`Ctrl+P` / `/`)

| Atajo | Acción |
| :--- | :--- |
| `Esc` | Volver a modo `Normal` / cerrar buscador o ayuda |
| `Ctrl+S` | Guardar al instante sin salir de `Insert` |
| `Ctrl+P` | Abrir buscador de archivos directamente |
| `Enter` | Nueva línea en `Insert` / abrir archivo en `Ctrl+P` / fijar búsqueda en `/` |
| `Backspace` / `Supr` | Borrar carácter anterior / siguiente (une líneas en extremos) |
| `Flechas` / `Home` / `End` | Mover el cursor libremente dentro de `Insert` |
| `Tab` | Insertar 4 espacios |
| `↑` / `↓` | Mover selección en la lista de archivos `Ctrl+P` |

---

## Arquitectura

`kuro` mantiene una arquitectura compacta y estricta de **6 módulos** sin dependencias innecesarias:

```text
src/
├── main.rs        # Inicialización de terminal, panic hook, CLI y bucle de eventos
├── app.rs         # Máquina de estados (Normal, Insert, Picker, Search) y undo/redo
├── buffer.rs      # Buffer UTF-8 indexado por carácter (char), snapshots y guardado atómico
├── fs_index.rs    # Escaneo del proyecto con `ignore` y filtrado fuzzy de rutas
├── highlight.rs   # Motor `syntect`, gramática JS/TS/TSX, tema Tokyo Night y caché por versión
└── ui.rs          # Renderizado en `ratatui`, números de línea, tabs=4 espacios e iconos Nerd Font
```

### Desarrollo y pruebas

```bash
cargo test
cargo clippy -- -D warnings
cargo build --release
```
