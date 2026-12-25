# AGENTS.md — Guía para Agentes en `kuro` (`kuro_ed`)

Este repositorio contiene **kuro** (crate `kuro_ed`), un editor de texto minimalista en terminal escrito en Rust. Todo cambio realizado por agentes o colaboradores humanos debe respetar estrictamente las reglas arquitectónicas y de contrato detalladas aquí.

## 1. Filosofía de producto

- **Minimalismo enfocado**: edición rápida de texto, resaltado de sintaxis Tokyo Night, buscador de archivos del proyecto, convenciones de formato (`.editorconfig` + micro-linter ligero), autocompletado ligero en memoria y terminal rápida integrada (`Ctrl+T` / `!`) sin servidores LSP pesados ni librerías PTY externas. No añadir clientes LSP externos, plugins complejos ni árboles laterales.
- **Más fácil que Vim clásico**:
  - Pasar de revisar (`Normal`) a escribir (`Insert`) debe ser inmediato (`i`, `a`, `I`, `A`, `o`, `O`, con `$` posicionando al final real de la línea).
  - Guardar debe ser instantáneo con `Ctrl+S` desde `Normal` o `Insert` (normalizando sangría/espacios y ofreciendo `GUARDAR COMO` si `buffer.path == None`).

## 2. Reglas de ingeniería (estrictas)

1. **Arquitectura modular de 9 módulos pequeños en `src/`**:
   - `src/main.rs`, `src/app.rs`, `src/buffer.rs`, `src/fs_index.rs`, `src/highlight.rs`, `src/format.rs`, `src/complete.rs`, `src/term.rs`, `src/ui.rs`.
   - No crear módulos adicionales ni `lib.rs` salvo instrucción explícita del usuario.
   - Mantener cada archivo por debajo de **~350–400 líneas**; si un módulo se acerca al límite, simplificar o refactorizar antes de añadir funcionalidad.
2. **Dependencias congeladas (`Cargo.toml`)**:
   - Únicamente `anyhow = "1"`, `crossterm = "0.28"`, `ratatui = "0.29"`, `ignore = "0.4"`, `syntect = "5"`.
   - Prohibido añadir crates adicionales, estructuras *rope*, traits innecesarios o macros complejas.
3. **Índices UTF-8 por carácter (`char`), nunca por byte**:
   - `Cursor.col` y `SearchMatch.col` representan **siempre índices de carácter UTF-8** (`chars().count()`).
   - Convertir de índice `char` a índice de byte **únicamente** en el punto exacto de mutación del `String` dentro de `src/buffer.rs` (`char_to_byte_idx`).
   - En `src/ui.rs`, calcular la columna visual en pantalla expandiendo `\t` a 4 espacios y midiendo el ancho Unicode de cada carácter (`Span::width`) para mantener alineado el cursor tras tabs o emojis (`🚀`).
4. **Teclado multiplataforma (Windows + Unix)**:
   - Filtrar siempre eventos con `KeyEventKind::Press` (en Windows `crossterm` emite también `Release`).
   - Distinguir atajos `Ctrl+<tecla>` puros (`CONTROL && !ALT`) de combinaciones `AltGr` (`CONTROL && ALT`), imprescindibles en Windows con teclados en español para escribir `{`, `}`, `[`, `]`, `@`, `\`, `~`.
5. **Integridad de terminal y de archivos**:
   - `src/main.rs` debe instalar siempre el *panic hook* **antes** de activar `enable_raw_mode()` y `EnterAlternateScreen`, restaurando modo raw, pantalla alterna y cursor en salidas normales y pánicos.
   - `TextBuffer::save()` debe realizar guardado atómico mediante `.kuro_tmp_<pid>` en el mismo directorio del destino, `sync_all()`, cierre del archivo antes de `fs::rename` (obligatorio en Windows), verificación de solo lectura y limpieza garantizada del temporal ante cualquier error manteniendo `dirty = true`.

## 3. Contrato público obligatorio

No romper nombres, visibilidad ni firmas de estos tipos y funciones públicas:

- **`src/buffer.rs`**:
  - `pub struct Cursor { pub row: usize, pub col: usize }`
  - `pub struct BufferSnapshot { pub lines: Vec<String>, pub cursor: Cursor, pub version: u64 }`
  - `pub struct TextBuffer { pub path: Option<PathBuf>, pub lines: Vec<String>, pub cursor: Cursor, pub dirty: bool, pub version: u64 }`
  - Métodos `pub`: `from_file`, `empty`, `save`, `move_cursor`, `insert_char`, `insert_newline`, `delete_back`, `line_count`, `snapshot`, `restore`.
- **`src/fs_index.rs`**:
  - `pub struct FileIndex { pub root: PathBuf, pub files: Vec<String> }` (rutas relativas normalizadas con `/`).
  - Métodos `pub`: `scan`, `filter`.
- **`src/highlight.rs`**:
  - `pub struct StyledToken { pub text: String, pub fg: Option<(u8, u8, u8)> }`
  - `pub struct Highlighter` con `new` y `highlight_lines(&mut self, path: Option<&Path>, version: u64, lines: &[String]) -> Vec<Vec<StyledToken>>`.
- **`src/app.rs`**:
  - `pub enum Mode { Normal, Insert, Picker, Search }`
  - `pub struct PickerState { pub query: String, pub matches: Vec<String>, pub selected: usize }`
  - `pub struct SearchMatch { pub row: usize, pub col: usize }`
  - `pub struct SearchState { pub query: String, pub matches: Vec<SearchMatch>, pub current: usize }`
  - `pub struct App` con sus 9 campos `pub` (`mode`, `buffer`, `scroll_row`, `picker`, `search`, `undo_stack`, `redo_stack`, `status`, `should_quit`) y métodos `pub`: `new`, `handle_key`, `ensure_cursor_visible`, `undo`, `redo`, `find_next`, `find_prev`.
- **`src/ui.rs`**:
  - `pub fn draw(frame: &mut ratatui::Frame, app: &mut App, highlighter: &mut Highlighter)`

## 4. Verificación antes de dar por terminado un cambio

Ejecutar siempre en la raíz del proyecto:

```powershell
cargo test
cargo clippy -- -D warnings
cargo build --release
```

Y comprobar que ningún archivo en `src/` supere el presupuesto de ~350–400 líneas ni deje archivos temporales `.kuro_tmp_*`.
