use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone)]
pub struct BufferSnapshot {
    pub lines: Vec<String>,
    pub cursor: Cursor,
    pub version: u64,
}

pub struct TextBuffer {
    pub path: Option<PathBuf>,
    pub lines: Vec<String>,
    pub cursor: Cursor,
    pub dirty: bool,
    pub version: u64,
}

pub(crate) fn char_len(s: &str) -> usize {
    s.chars().count()
}

pub(crate) fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(s.len())
}

impl TextBuffer {
    pub fn from_file(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("No se pudo leer {}", path.display()))?;
        let trimmed = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(&raw);
        let mut lines: Vec<String> = if trimmed.is_empty() {
            vec![String::new()]
        } else {
            trimmed
                .split('\n')
                .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
                .collect()
        };
        if lines.is_empty() {
            lines.push(String::new());
        }
        Ok(Self {
            path: Some(path.to_path_buf()),
            lines,
            cursor: Cursor { row: 0, col: 0 },
            dirty: false,
            version: 0,
        })
    }

    pub fn empty(path: Option<PathBuf>) -> Self {
        Self {
            path,
            lines: vec![String::new()],
            cursor: Cursor { row: 0, col: 0 },
            dirty: false,
            version: 0,
        }
    }

    pub fn save(&mut self) -> Result<()> {
        let path = self.path.as_ref().ok_or_else(|| anyhow!("El buffer no tiene ruta"))?;
        if let Ok(meta) = fs::metadata(path) {
            if meta.permissions().readonly() {
                bail!("Archivo en modo solo lectura: {}", path.display());
            }
        }
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if dir != Path::new(".") && !dir.exists() {
            fs::create_dir_all(dir)?;
        }

        let tmp_path = dir.join(format!(".kuro_tmp_{}", std::process::id()));
        let content = if self.lines.len() == 1 && self.lines[0].is_empty() {
            String::new()
        } else {
            format!("{}\n", self.lines.join("\n"))
        };

        let result = (|| -> Result<()> {
            {
                let mut file = File::create(&tmp_path)
                    .with_context(|| format!("No se pudo crear {}", tmp_path.display()))?;
                file.write_all(content.as_bytes())?;
                let _ = file.sync_all();
            }
            fs::rename(&tmp_path, path)
                .with_context(|| format!("No se pudo guardar {}", path.display()))?;
            Ok(())
        })();

        if let Err(err) = result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        self.dirty = false;
        Ok(())
    }

    pub fn move_cursor(&mut self, d_row: isize, d_col: isize) {
        self.ensure_non_empty();
        let last_row = self.lines.len() - 1;
        let cur_row = self.cursor.row.min(last_row);
        let cur_col = self.cursor.col.min(char_len(&self.lines[cur_row]));
        let new_row = cur_row.saturating_add_signed(d_row).min(last_row);
        let max_col = char_len(&self.lines[new_row]);
        let base_col = if d_row != 0 && d_col == 0 { cur_col.min(max_col) } else { cur_col };
        self.cursor = Cursor {
            row: new_row,
            col: base_col.saturating_add_signed(d_col).min(max_col),
        };
    }

    pub fn insert_char(&mut self, ch: char) {
        if ch == '\n' {
            self.insert_newline();
            return;
        }
        self.clamp_cursor();
        let byte_idx = char_to_byte_idx(&self.lines[self.cursor.row], self.cursor.col);
        self.lines[self.cursor.row].insert(byte_idx, ch);
        self.cursor.col += 1;
        self.touch();
    }

    pub fn insert_newline(&mut self) {
        self.clamp_cursor();
        let byte_idx = char_to_byte_idx(&self.lines[self.cursor.row], self.cursor.col);
        let rest = self.lines[self.cursor.row].split_off(byte_idx);
        self.lines.insert(self.cursor.row + 1, rest);
        self.cursor = Cursor { row: self.cursor.row + 1, col: 0 };
        self.touch();
    }

    pub fn delete_back(&mut self) {
        self.clamp_cursor();
        let (row, col) = (self.cursor.row, self.cursor.col);
        if col > 0 {
            let start_b = char_to_byte_idx(&self.lines[row], col - 1);
            let end_b = char_to_byte_idx(&self.lines[row], col);
            self.lines[row].replace_range(start_b..end_b, "");
            self.cursor.col = col - 1;
            self.touch();
        } else if row > 0 {
            let current = self.lines.remove(row);
            let prev_len = char_len(&self.lines[row - 1]);
            self.lines[row - 1].push_str(&current);
            self.cursor = Cursor { row: row - 1, col: prev_len };
            self.touch();
        }
    }

    pub fn line_count(&self) -> usize {
        self.lines.len().max(1)
    }

    pub fn snapshot(&self) -> BufferSnapshot {
        BufferSnapshot {
            lines: self.lines.clone(),
            cursor: self.cursor,
            version: self.version,
        }
    }

    pub fn restore(&mut self, snap: BufferSnapshot) {
        let differs = self.lines != snap.lines;
        self.lines = if snap.lines.is_empty() { vec![String::new()] } else { snap.lines };
        let row = snap.cursor.row.min(self.lines.len() - 1);
        let col = snap.cursor.col.min(char_len(&self.lines[row]));
        self.cursor = Cursor { row, col };
        if differs {
            self.dirty = true;
        }
        self.version = self.version.max(snap.version).wrapping_add(1);
    }

    pub(crate) fn current_line_len(&self) -> usize {
        self.lines.get(self.cursor.row).map(|l| char_len(l)).unwrap_or(0)
    }

    pub(crate) fn first_non_ws_col(&self) -> usize {
        self.lines
            .get(self.cursor.row)
            .map(|l| l.chars().take_while(|c| c.is_whitespace()).count())
            .unwrap_or(0)
    }

    pub(crate) fn search_utf8(&self, query: &str) -> Vec<(usize, usize)> {
        if query.is_empty() { return Vec::new(); }
        let q: Vec<char> = query.chars().collect();
        let mut out = Vec::new();
        for (row, line) in self.lines.iter().enumerate() {
            if char_len(line) < q.len() { continue; }
            let lc: Vec<char> = line.chars().collect();
            for col in 0..=(lc.len() - q.len()) {
                if lc[col..col + q.len()].iter().zip(&q).all(|(a, b)| a.to_lowercase().eq(b.to_lowercase())) {
                    out.push((row, col));
                }
            }
        }
        out
    }

    pub(crate) fn delete_forward(&mut self) -> bool {
        self.clamp_cursor();
        let (row, col) = (self.cursor.row, self.cursor.col);
        if col < char_len(&self.lines[row]) {
            let s = char_to_byte_idx(&self.lines[row], col);
            let e = char_to_byte_idx(&self.lines[row], col + 1);
            self.lines[row].replace_range(s..e, "");
            self.touch();
            true
        } else if row + 1 < self.lines.len() {
            let next = self.lines.remove(row + 1);
            self.lines[row].push_str(&next);
            self.touch();
            true
        } else {
            false
        }
    }

    pub(crate) fn delete_line(&mut self) -> bool {
        self.clamp_cursor();
        if self.lines.len() == 1 {
            if self.lines[0].is_empty() {
                return false;
            }
            self.lines[0].clear();
            self.cursor.col = 0;
        } else {
            self.lines.remove(self.cursor.row);
            self.cursor.row = self.cursor.row.min(self.lines.len() - 1);
            self.cursor.col = self.cursor.col.min(char_len(&self.lines[self.cursor.row]));
        }
        self.touch();
        true
    }

    pub(crate) fn move_word_forward(&mut self) {
        self.clamp_cursor();
        let chars: Vec<char> = self.lines[self.cursor.row].chars().collect();
        let mut i = self.cursor.col;
        if i >= chars.len() {
            if self.cursor.row + 1 < self.lines.len() {
                self.cursor.row += 1;
                self.cursor.col = self.first_non_ws_col();
            }
            return;
        }
        let is_w = |c: char| c.is_alphanumeric() || c == '_';
        let start_w = is_w(chars[i]);
        while i < chars.len() && !chars[i].is_whitespace() && is_w(chars[i]) == start_w {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        self.cursor.col = i;
    }

    pub(crate) fn move_word_backward(&mut self) {
        self.clamp_cursor();
        if self.cursor.col == 0 {
            if self.cursor.row > 0 {
                self.cursor.row -= 1;
                self.cursor.col = char_len(&self.lines[self.cursor.row]);
            }
            return;
        }
        let chars: Vec<char> = self.lines[self.cursor.row].chars().collect();
        let is_w = |c: char| c.is_alphanumeric() || c == '_';
        let mut i = self.cursor.col.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let target_w = is_w(chars[i - 1]);
            while i > 0 && !chars[i - 1].is_whitespace() && is_w(chars[i - 1]) == target_w {
                i -= 1;
            }
        }
        self.cursor.col = i;
    }

    fn ensure_non_empty(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
    }

    fn clamp_cursor(&mut self) {
        self.ensure_non_empty();
        self.cursor.row = self.cursor.row.min(self.lines.len() - 1);
        self.cursor.col = self.cursor.col.min(char_len(&self.lines[self.cursor.row]));
    }

    fn touch(&mut self) {
        self.dirty = true;
        self.version = self.version.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!(
            "kuro_buf_{}_{}_{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn utf8_and_empty_editing_work_safely() {
        let mut buf = TextBuffer::empty(None);
        buf.move_cursor(-5, -5);
        assert_eq!(buf.cursor, Cursor { row: 0, col: 0 });
        for ch in "piña 🚀 áéí".chars() {
            buf.insert_char(ch);
        }
        assert_eq!(buf.cursor.col, 10);
        buf.move_cursor(0, -5);
        buf.delete_back();
        assert_eq!(buf.lines[0], "piña🚀 áéí");
        buf.insert_newline();
        assert_eq!(buf.lines, vec!["piña", "🚀 áéí"]);
        buf.delete_back();
        assert_eq!(buf.lines, vec!["piña🚀 áéí"]);
    }

    #[test]
    fn atomic_save_leaves_no_tmp_and_keeps_dirty_on_readonly() {
        let dir = test_dir("save");
        let file = dir.join("nota.txt");
        let mut buf = TextBuffer::empty(Some(file.clone()));
        "hola kuro".chars().for_each(|c| buf.insert_char(c));
        buf.save().unwrap();
        assert!(!buf.dirty);
        assert_eq!(TextBuffer::from_file(&file).unwrap().lines, vec!["hola kuro"]);

        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms.clone()).unwrap();

        let mut ro = TextBuffer::from_file(&file).unwrap();
        ro.insert_char('!');
        assert!(ro.save().is_err());
        assert!(ro.dirty);
        let has_tmp = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().starts_with(".kuro_tmp_"));
        assert!(!has_tmp);

        perms.set_readonly(false);
        let _ = fs::set_permissions(&file, perms);
        let _ = fs::remove_dir_all(&dir);
    }
}
