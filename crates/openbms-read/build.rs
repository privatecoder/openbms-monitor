//! Compiles the generated help pages (`help/<lang>/<id>.md`, from `tools/gen_help.py`) into the reader: the MCP
//! server's `help_topic` tool, the alarm catalog (every `alarm.*` id) and the switch names.

use std::fmt::Write;
use std::path::{Path, PathBuf};

fn pages(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir).expect("help pages exist").map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    files.sort();
    files
}

fn main() {
    let help = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../help");
    println!("cargo:rerun-if-changed={}", help.display());
    // (lang, id, text); the text is included, the path is not kept in the binary
    let mut out = String::from("pub const PAGES: &[(&str, &str, &str)] = &[\n");
    for lang in ["de", "en"] {
        let dir = help.join(lang);
        println!("cargo:rerun-if-changed={}", dir.display());
        for f in pages(&dir) {
            let id = f.file_stem().unwrap().to_string_lossy().into_owned();
            writeln!(out, "    ({lang:?}, {id:?}, include_str!({:?})),", f.canonicalize().unwrap().display().to_string()).unwrap();
        }
    }
    out.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("help_pages.rs"), out).unwrap();
}
