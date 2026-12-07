//! Runs the commands of the user guide (`docs/guide/src/*.md`) and checks
//! that their output is the one written there, so the guide never goes
//! stale.
//!
//! Each ```` ```console ```` block holds `$ regrex ...` lines, each followed
//! by its exact output. `> name` at the end of a command saves its output
//! under that name for the next commands of the same page.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The commands of `page`, each with the output written under it.
fn commands(page: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_block = false;
    let mut current: Option<(String, Vec<&str>)> = None;
    for line in page.lines() {
        if !in_block {
            in_block = line.trim() == "```console";
            continue;
        }
        let end = line.trim() == "```";
        if end || line.starts_with("$ ") {
            if let Some((cmd, lines)) = current.take() {
                out.push((cmd, lines.join("\n")));
            }
        }
        if end {
            in_block = false;
        } else if let Some(cmd) = line.strip_prefix("$ ") {
            current = Some((cmd.to_string(), Vec::new()));
        } else if let Some((_, lines)) = current.as_mut() {
            lines.push(line);
        }
    }
    out
}

#[test]
fn the_guide_shows_what_regrex_prints() {
    let dir = repo().join("docs/guide/src");
    let tmp = std::env::temp_dir().join(format!("regrex-guide-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut pages: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    pages.sort();
    let mut checked = 0;
    for page in pages {
        let text = std::fs::read_to_string(&page).unwrap();
        let mut saved: HashMap<String, PathBuf> = HashMap::new();
        for (cmd, expected) in commands(&text) {
            let (cmd, save) = match cmd.split_once(" > ") {
                Some((cmd, name)) => (cmd.to_string(), Some(name.trim().to_string())),
                None => (cmd, None),
            };
            let mut words = cmd.split_whitespace();
            assert_eq!(words.next(), Some("regrex"), "{}: {cmd}", page.display());
            let args: Vec<String> = words
                .map(|w| {
                    saved
                        .get(w)
                        .map_or(w.to_string(), |p| p.display().to_string())
                })
                .collect();
            let run = Command::new(env!("CARGO_BIN_EXE_regrex"))
                .args(&args)
                .current_dir(repo())
                .output()
                .expect("binary runs");
            assert!(
                run.status.success(),
                "{}: {cmd}\n{}",
                page.display(),
                String::from_utf8_lossy(&run.stderr)
            );
            let mut stdout = String::from_utf8_lossy(&run.stdout).into_owned();
            if let Some(name) = save {
                let path = tmp.join(&name);
                std::fs::write(&path, &stdout).unwrap();
                saved.insert(name, path);
                stdout.clear();
            }
            for (name, path) in &saved {
                stdout = stdout.replace(&path.display().to_string(), name);
            }
            let tidy = |s: &str| {
                s.lines()
                    .map(str::trim_end)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim_end()
                    .to_string()
            };
            assert_eq!(tidy(&stdout), tidy(&expected), "{}: {cmd}", page.display());
            checked += 1;
        }
    }
    std::fs::remove_dir_all(&tmp).unwrap();
    assert!(checked >= 5, "only {checked} commands found in the guide");
}
