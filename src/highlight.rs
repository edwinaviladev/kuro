use std::path::{Path, PathBuf};
use std::str::FromStr;

use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{SyntaxDefinition, SyntaxReference, SyntaxSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledToken {
    pub text: String,
    pub fg: Option<(u8, u8, u8)>,
}

struct HighlightCache {
    path: Option<PathBuf>,
    version: u64,
    line_count: usize,
    tokens: Vec<Vec<StyledToken>>,
}

pub struct Highlighter {
    syntax_set: SyntaxSet,
    theme: Theme,
    cache: Option<HighlightCache>,
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl Highlighter {
    pub fn new() -> Self {
        let mut builder = SyntaxSet::load_defaults_nonewlines().into_builder();
        if let Ok(ts_def) = SyntaxDefinition::load_from_str(TS_JS_SYNTAX, false, None) {
            builder.add(ts_def);
        }
        Self {
            syntax_set: builder.build(),
            theme: tokyo_night_theme(),
            cache: None,
        }
    }

    pub fn highlight_lines(
        &mut self,
        path: Option<&Path>,
        version: u64,
        lines: &[String],
    ) -> Vec<Vec<StyledToken>> {
        if let Some(cached) = &self.cache {
            if cached.path.as_deref() == path
                && cached.version == version
                && cached.line_count == lines.len()
            {
                return cached.tokens.clone();
            }
        }

        let syntax = path
            .and_then(|p| p.extension())
            .and_then(|ext| ext.to_str())
            .and_then(|ext| self.find_syntax_for_ext(ext))
            .filter(|syn| syn.name != "Plain Text");

        let tokens: Vec<Vec<StyledToken>> = match syntax {
            Some(syn) => {
                let mut highlighter = HighlightLines::new(syn, &self.theme);
                lines
                    .iter()
                    .map(|line| {
                        if line.is_empty() {
                            return Vec::new();
                        }
                        match highlighter.highlight_line(line, &self.syntax_set) {
                            Ok(ranges) => ranges
                                .into_iter()
                                .filter(|(_, text)| !text.is_empty())
                                .map(|(style, text)| StyledToken {
                                    text: text.to_string(),
                                    fg: Some((
                                        style.foreground.r,
                                        style.foreground.g,
                                        style.foreground.b,
                                    )),
                                })
                                .collect(),
                            Err(_) => vec![StyledToken { text: line.clone(), fg: None }],
                        }
                    })
                    .collect()
            }
            None => lines
                .iter()
                .map(|line| {
                    if line.is_empty() {
                        Vec::new()
                    } else {
                        vec![StyledToken { text: line.clone(), fg: None }]
                    }
                })
                .collect(),
        };

        self.cache = Some(HighlightCache {
            path: path.map(Path::to_path_buf),
            version,
            line_count: lines.len(),
            tokens: tokens.clone(),
        });

        tokens
    }

    fn find_syntax_for_ext(&self, ext: &str) -> Option<&SyntaxReference> {
        let lower = ext.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx"
        ) {
            return self
                .syntax_set
                .find_syntax_by_name("TypeScript")
                .or_else(|| self.syntax_set.find_syntax_by_extension("js"));
        }
        if lower == "scss" {
            return self
                .syntax_set
                .find_syntax_by_extension("scss")
                .or_else(|| self.syntax_set.find_syntax_by_extension("css"));
        }
        self.syntax_set.find_syntax_by_extension(&lower)
    }
}

fn rule(scopes: &str, r: u8, g: u8, b: u8) -> ThemeItem {
    ThemeItem {
        scope: ScopeSelectors::from_str(scopes).expect("valid Tokyo Night scope"),
        style: StyleModifier {
            foreground: Some(Color { r, g, b, a: 0xFF }),
            background: None,
            font_style: None,
        },
    }
}

fn tokyo_night_theme() -> Theme {
    Theme {
        name: Some("Tokyo Night".to_string()),
        author: Some("kuro".to_string()),
        settings: ThemeSettings {
            foreground: Some(Color { r: 192, g: 202, b: 245, a: 0xFF }), // #c0caf5
            background: Some(Color { r: 26, g: 27, b: 38, a: 0xFF }),    // #1a1b26
            ..ThemeSettings::default()
        },
        scopes: vec![
            rule("comment, punctuation.definition.comment", 86, 95, 137), // #565f89
            rule("string, string.quoted, string.template", 158, 206, 106), // #9ece6a
            rule("constant.character.escape, constant.character.entity, punctuation.section.embedded", 137, 221, 255), // #89ddff
            rule("constant.numeric, constant.language, constant.other, support.constant, keyword.other.unit, punctuation.definition.constant", 255, 158, 100), // #ff9e64
            rule("variable.language, entity.name.tag", 247, 118, 142),    // #f7768e
            rule("keyword, storage.type, storage.modifier, punctuation.definition.keyword", 187, 154, 247), // #bb9af7
            rule("keyword.operator, punctuation.accessor, punctuation.definition.tag, punctuation.separator", 137, 221, 255), // #89ddff
            rule("entity.name.function, support.function, meta.function-call", 122, 162, 247), // #7aa2f7
            rule("entity.name.function.macro, support.macro, meta.decorator, variable.parameter, entity.other.attribute-name.id", 224, 175, 104), // #e0af68
            rule("entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, entity.name.trait, support.type, support.class, entity.other.attribute-name.class", 42, 195, 222), // #2ac3de
            rule("variable.other.property, variable.other.member, entity.other.attribute-name, support.type.property-name", 115, 218, 202), // #73daca
            rule("entity.name.namespace, support.module, entity.other.attribute-name.pseudo-class, entity.other.attribute-name.pseudo-element, variable.other.custom-property", 125, 207, 255), // #7dcfff
        ],
    }
}

const TS_JS_SYNTAX: &str = r#"%YAML 1.2
---
name: TypeScript
file_extensions: [ts, tsx, mts, cts, jsx, mjs, cjs]
scope: source.ts
contexts:
  main:
    - match: '//.*$'
      scope: comment.line.double-slash.ts
    - match: '/\*'
      scope: punctuation.definition.comment.ts
      push: block_comment
    - match: '"(?:[^"\\]|\\.)*"?'
      scope: string.quoted.double.ts
    - match: "'(?:[^'\\\\]|\\\\.)*'?"
      scope: string.quoted.single.ts
    - match: '`'
      scope: punctuation.definition.string.begin.ts
      push: template_string
    - match: '(</?)([A-Z][A-Za-z0-9_.]*)\b'
      captures:
        1: punctuation.definition.tag.ts
        2: support.class.component.ts
    - match: '(</?)([a-z][a-z0-9-]*)(?=[\s/>])'
      captures:
        1: punctuation.definition.tag.ts
        2: entity.name.tag.ts
    - match: '/>'
      scope: punctuation.definition.tag.ts
    - match: '@[A-Za-z_$][A-Za-z0-9_$.]*'
      scope: meta.decorator.ts
    - match: '\b(if|else|for|of|in|while|do|switch|case|default|break|continue|return|throw|try|catch|finally|yield|await|async|import|export|from|as|satisfies|typeof|keyof|infer|instanceof|new|delete|void|debugger)\b'
      scope: keyword.control.ts
    - match: '\b(const|let|var|function|class|interface|type|enum|namespace|module|declare|abstract|implements|extends|readonly|private|protected|public|static|override|get|set)\b'
      scope: storage.type.ts
    - match: '\b(true|false|null|undefined|NaN|Infinity)\b'
      scope: constant.language.ts
    - match: '\b(this|super|arguments|globalThis)\b'
      scope: variable.language.ts
    - match: '\b(string|number|boolean|bigint|symbol|any|unknown|never|object|Promise|Array|ReadonlyArray|Record|Partial|Required|Readonly|Pick|Omit|Exclude|Extract|NonNullable|ReturnType|Parameters|Map|Set|Date|RegExp|Error|console|Math|JSON|Object|window|document|process)\b'
      scope: support.type.ts
    - match: '\b(?:0[xX][0-9a-fA-F_]+n?|0[bB][01_]+n?|0[oO][0-7_]+n?|[0-9][0-9_]*(?:\.[0-9_]+)?(?:[eE][+-]?[0-9_]+)?n?)\b'
      scope: constant.numeric.ts
    - match: '\b([a-zA-Z_$][A-Za-z0-9_$]*)\s*(?=\(|\<[^>\n]+\>\s*\()'
      captures:
        1: entity.name.function.ts
    - match: '\b[A-Z][A-Za-z0-9_$]*\b'
      scope: entity.name.type.ts
    - match: '\b([a-zA-Z_$][A-Za-z0-9_$]*)\s*(?=:(?!:)|=(?!=))'
      captures:
        1: variable.other.property.ts
    - match: '(\??\.)\s*([a-zA-Z_$][A-Za-z0-9_$]*)\b(?!\s*\()'
      captures:
        1: punctuation.accessor.ts
        2: variable.other.property.ts
    - match: '=>|\.\.\.|\?\?|\?\.|[=!]==?|[<>]=?|[+\-*/%&|^~!?:=]+'
      scope: keyword.operator.ts
  block_comment:
    - meta_scope: comment.block.ts
    - match: '\*/'
      pop: true
  template_string:
    - meta_scope: string.template.ts
    - match: '\\.'
      scope: constant.character.escape.ts
    - match: '\$\{'
      scope: punctuation.section.embedded.begin.ts
      push: template_expr
    - match: '`'
      pop: true
  template_expr:
    - meta_content_scope: source.ts.embedded
    - match: '\}'
      scope: punctuation.section.embedded.end.ts
      pop: true
    - include: main
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_rust_js_and_ts_tokyo_night_highlighting_work() {
        let mut hl = Highlighter::new();
        let rs = vec!["fn main() { let x = 42; }".to_string()];
        assert_eq!(hl.highlight_lines(Some(Path::new("SIN_EXT")), 0, &rs)[0][0].fg, None);
        assert_eq!(hl.highlight_lines(None, 0, &rs)[0][0].fg, None);
        assert!(hl.highlight_lines(Some(Path::new("main.rs")), 1, &rs)[0].iter().any(|t| t.fg == Some((187, 154, 247))));

        let ts = vec![
            "interface User { name: string; }".to_string(),
            "export const greet = (u: User) => `Hola ${u.name}`;".to_string(),
            "const view = <Card title=\"ok\" active={true} />;".to_string(),
        ];
        for file in ["app.js", "app.mjs", "app.jsx", "app.ts", "app.tsx"] {
            let out = hl.highlight_lines(Some(Path::new(file)), 2, &ts);
            assert!(out[0].iter().any(|t| t.fg == Some((187, 154, 247))), "{file} keyword");
            assert!(out[0].iter().any(|t| t.fg == Some((42, 195, 222))), "{file} type");
            assert!(out[1].iter().any(|t| t.fg == Some((158, 206, 106))), "{file} template");
        }

        let html = vec!["<section class=\"hero\">Hola</section>".to_string()];
        let h_out = hl.highlight_lines(Some(Path::new("index.html")), 3, &html);
        assert!(h_out[0].iter().any(|t| t.fg == Some((247, 118, 142)))); // tag #f7768e
        assert!(h_out[0].iter().any(|t| t.fg == Some((158, 206, 106)))); // attr string #9ece6a

        let css = vec![".hero { display: flex; padding: 16px; color: #c0caf5; }".to_string()];
        for file in ["styles.css", "styles.scss"] {
            let c_out = hl.highlight_lines(Some(Path::new(file)), 4, &css);
            assert!(c_out[0].len() > 3, "{file} tokenized");
            assert!(c_out[0].iter().any(|t| t.fg.is_some()), "{file} colored");
        }
    }
}
