//! No first name of our demos and fixtures in what the bridge gives a model (06/12: the offers' pass copied the
//! example « l'anniversaire de Léa » of its instructions as a fact and offered a gift for a Léa nobody knows).
//!
//! Every string literal of `src/` (its tests and their files left out: `tests.rs`, `*_tests.rs`, `*_contract.rs`, what
//! follows `#[cfg(test)] mod`), and the agents' skills, catalogue and templates of `assets/`: a model's instructions,
//! the rules and tool descriptions agents get, the passes' prompts. An example there is a form (« <prénom> », « <the
//! day> ») or has no person in it. Doc comments and test fixtures are free.

use std::path::{Path, PathBuf};

use regex::Regex;

/// The first names our demos, fixtures and tests use (and the owner's own).
const NAMES: &[&str] = &[
    "Léa", "Lea", "Marc", "Paul", "Inès", "Ines", "Tom", "Marie", "Sam", "Max", "Zoé", "Zoe", "Chi", "Camille", "Claire",
    "Sophie", "Lucas", "Léon", "Martin", "Dupont", "Durand", "Alex", "Emma", "Hugo", "Julie", "Nina", "Jules",
];

/// (file, name): where that word is no example given to a model.
const NOT_A_MODELS: &[(&str, &str, &str)] = &[
    ("src/approval_level.rs", "Alex", "the table's `why`: the owner's notes on each rule, never sent"),
    ("src/tools_knowledge/entities.rs", "Chi", "the HTML entity « &Chi; »"),
    ("assets/obsidian-skills/obsidian-bases/SKILL.md", "Max", "Obsidian's `Max` function"),
];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The string literals of Rust source: "…" (a `\` at a line's end joins the next line without its indent), r"…",
/// r#"…"#; never in comments or char literals.
fn literals(src: &str) -> Vec<(usize, String)> {
    let b: Vec<char> = src.chars().collect();
    let (mut i, mut line, mut out) = (0usize, 1usize, Vec::new());
    let at = |i: usize, s: &str| s.chars().enumerate().all(|(k, c)| b.get(i + k) == Some(&c));
    while i < b.len() {
        let c = b[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if at(i, "//") {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if at(i, "/*") {
            while i < b.len() && !at(i, "*/") {
                line += usize::from(b[i] == '\n');
                i += 1;
            }
            i += 2;
        } else if (c == 'r' || (c == 'b' && b.get(i + 1) == Some(&'r')))
            && (i == 0 || !(b[i - 1].is_alphanumeric() || b[i - 1] == '_'))
            && {
                let mut k = i + if c == 'b' { 2 } else { 1 };
                while b.get(k) == Some(&'#') {
                    k += 1;
                }
                b.get(k) == Some(&'"')
            }
        {
            let mut k = i + if c == 'b' { 2 } else { 1 };
            let mut hashes = 0;
            while b[k] == '#' {
                hashes += 1;
                k += 1;
            }
            let close: String = std::iter::once('"').chain(std::iter::repeat_n('#', hashes)).collect();
            let start = k + 1;
            let mut j = start;
            while j < b.len() && !at(j, &close) {
                j += 1;
            }
            let text: String = b[start..j.min(b.len())].iter().collect();
            out.push((line, text.clone()));
            line += text.matches('\n').count();
            i = j + close.chars().count();
        } else if c == '\'' {
            // a char literal ('"', '\'', '\u{..}') or a lifetime
            if b.get(i + 1) == Some(&'\\') {
                let mut j = i + 2;
                while j < b.len() && b[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
            } else if b.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
        } else if c == '"' {
            let (mut j, mut text, start_line) = (i + 1, String::new(), line);
            while j < b.len() && b[j] != '"' {
                if b[j] == '\\' && b.get(j + 1) == Some(&'\n') {
                    line += 1;
                    j += 2;
                    while j < b.len() && b[j].is_whitespace() {
                        line += usize::from(b[j] == '\n');
                        j += 1;
                    }
                    continue;
                }
                if b[j] == '\\' {
                    text.push(b[j]);
                    text.push(b[j + 1]);
                    j += 2;
                    continue;
                }
                line += usize::from(b[j] == '\n');
                text.push(b[j]);
                j += 1;
            }
            out.push((start_line, text));
            i = j + 1;
        } else {
            i += 1;
        }
    }
    out
}

fn test_part(name: &str) -> bool {
    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_contract.rs")
}

#[test]
fn no_first_name_of_our_demos_in_what_a_model_reads() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let names = Regex::new(&format!(r"\b({})\b", NAMES.join("|"))).unwrap();
    let tests_start = Regex::new(r"#\[cfg\(test\)\]\s*(pub(\([a-z]+\))?\s+)?mod ").unwrap();
    let allowed = |file: &str, name: &str| NOT_A_MODELS.iter().any(|(f, n, _)| *f == file && *n == name);
    let mut found: Vec<String> = Vec::new();
    let mut seen = 0;

    let mut sources = Vec::new();
    files(&root.join("src"), &mut sources);
    for path in sources.iter().filter(|p| p.extension().is_some_and(|e| e == "rs")) {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if test_part(&name) {
            continue;
        }
        let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(path).unwrap();
        let code = tests_start.find(&text).map(|m| &text[..m.start()]).unwrap_or(&text);
        for (line, literal) in literals(code) {
            seen += 1;
            for m in names.find_iter(&literal) {
                if !allowed(&file, m.as_str()) {
                    let mut from = m.start().saturating_sub(50);
                    while !literal.is_char_boundary(from) {
                        from -= 1;
                    }
                    let around: String = literal[from..].chars().take(110).collect();
                    found.push(format!("{file}:{line}: « {} » in …{around}…", m.as_str()));
                }
            }
        }
    }

    let mut assets = Vec::new();
    for dir in ["assets/skills", "assets/obsidian-skills", "assets/catalogue"] {
        files(&root.join(dir), &mut assets);
    }
    for file in ["assets/agent_templates.yaml", "assets/tool_catalog.yaml", "assets/connections.yaml"] {
        assets.push(root.join(file));
    }
    for path in &assets {
        let Ok(text) = std::fs::read_to_string(path) else { continue };   // an image, a font
        let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let yaml = file.ends_with(".yaml");
        for (n, line) in text.lines().enumerate() {
            // a YAML comment is no one's instructions
            if yaml && line.trim_start().starts_with('#') {
                continue;
            }
            for m in names.find_iter(line) {
                if !allowed(&file, m.as_str()) {
                    found.push(format!("{file}:{}: « {} » in {}", n + 1, m.as_str(), line.trim()));
                }
            }
        }
    }
    assert!(seen > 5000, "the literals were read ({seen})");
    assert!(found.is_empty(), "a first name of our demos where a model reads it: write a form (« <prénom> ») or an example \
        with no person\n{}", found.join("\n"));
}

#[test]
fn the_literals_are_read_as_rust_writes_them() {
    let src = "// « Léa » in a comment\nconst A: &str = \"one \\\n    two\";\nlet c = '\"'; let d = r#\"raw \"Léa\"\"#; /* Paul */ \"x\"";
    let got: Vec<String> = literals(src).into_iter().map(|(_, t)| t).collect();
    assert_eq!(got, vec!["one two".to_string(), "raw \"Léa\"".to_string(), "x".to_string()]);
}
