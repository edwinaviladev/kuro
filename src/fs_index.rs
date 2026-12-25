use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ignore::WalkBuilder;

pub struct FileIndex {
    pub root: PathBuf,
    pub files: Vec<String>,
}

pub(crate) fn rel_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

impl FileIndex {
    pub fn scan(root: &Path) -> Result<Self> {
        let meta = std::fs::metadata(root)
            .with_context(|| format!("No se pudo acceder a la raíz {}", root.display()))?;
        if !meta.is_dir() {
            anyhow::bail!("La ruta raíz no es un directorio: {}", root.display());
        }

        let mut builder = WalkBuilder::new(root);
        builder
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .require_git(false)
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let name = entry.file_name().to_string_lossy();
                name != ".git" && name != "target" && !name.starts_with(".kuro_tmp_")
            });

        let mut files = Vec::new();
        for result in builder.build() {
            let entry = match result {
                Ok(e) => e,
                Err(_) => continue,
            };
            if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                continue;
            }
            if let Ok(rel) = entry.path().strip_prefix(root) {
                let normalized = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                if !normalized.is_empty() {
                    files.push(normalized);
                }
            }
        }
        files.sort();

        Ok(Self {
            root: root.to_path_buf(),
            files,
        })
    }

    pub fn filter(&self, query: &str, limit: usize) -> Vec<String> {
        if limit == 0 {
            return Vec::new();
        }
        let q = query.trim();
        if q.is_empty() {
            return self.files.iter().take(limit).cloned().collect();
        }

        let q_lower = q.to_lowercase();
        let q_chars: Vec<char> = q_lower.chars().collect();

        let mut scored: Vec<(i32, usize, &String)> = self
            .files
            .iter()
            .filter_map(|path| score_path(path, &q_lower, &q_chars).map(|s| (s, path.len(), path)))
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(b.2))
        });

        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, p)| p.clone())
            .collect()
    }
}

fn score_path(path: &str, q_lower: &str, q_chars: &[char]) -> Option<i32> {
    let p_lower = path.to_lowercase();
    let file_name = p_lower.rsplit('/').next().unwrap_or(&p_lower);

    if file_name == q_lower {
        return Some(1000);
    }
    if file_name.starts_with(q_lower) {
        return Some(850);
    }
    if let Some(pos) = file_name.find(q_lower) {
        return Some(700 - pos as i32);
    }
    if let Some(pos) = p_lower.find(q_lower) {
        return Some(500 - (pos as i32).min(200));
    }

    // Coincidencia fuzzy por subsecuencia en orden
    let mut qi = 0usize;
    let mut first = None;
    let mut last = 0usize;
    for (pi, ch) in p_lower.chars().enumerate() {
        if qi < q_chars.len() && ch == q_chars[qi] {
            if first.is_none() {
                first = Some(pi);
            }
            last = pi;
            qi += 1;
        }
    }
    if qi == q_chars.len() {
        let span = last.saturating_sub(first.unwrap_or(0));
        Some(300 - (span as i32).min(250))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn scan_ignores_git_target_and_gitignore_entries() {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "kuro_idx_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join("target/debug")).unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("logs")).unwrap();

        fs::write(dir.join(".gitignore"), "logs/\n*.secret\n").unwrap();
        fs::write(dir.join(".git/config"), "x").unwrap();
        fs::write(dir.join("target/debug/bin"), "x").unwrap();
        fs::write(dir.join("logs/app.log"), "x").unwrap();
        fs::write(dir.join("clave.secret"), "x").unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(dir.join("README.md"), "# kuro").unwrap();

        let idx = FileIndex::scan(&dir).unwrap();
        assert!(idx.files.contains(&"src/main.rs".to_string()));
        assert!(idx.files.contains(&"README.md".to_string()));
        assert!(!idx.files.iter().any(|f| f.starts_with(".git/")));
        assert!(!idx.files.iter().any(|f| f.starts_with("target/")));
        assert!(!idx.files.iter().any(|f| f.starts_with("logs/")));
        assert!(!idx.files.iter().any(|f| f.ends_with(".secret")));

        assert_eq!(idx.filter("main", 5), vec!["src/main.rs".to_string()]);
        assert!(idx.filter("no_existe_xyz", 10).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
