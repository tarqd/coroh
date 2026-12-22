//! The plugin raises the engine's own dialog in one place (DESIGN.md §12):
//! `ask.ts`, which refuses what is not a person's act and takes exactly its
//! yes label for a yes. And the size warning moves in one place ("Limits"):
//! `limit.ts`, used by the person's command and the pane's Button and by no
//! file that answers a tool. The plugin's own tests cannot read its files, so
//! these do.

use std::path::Path;

#[test]
fn only_ask_ts_raises_a_dialog_and_only_two_files_use_it() {
    let hooks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh/hooks");
    let (mut raise, mut import) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(&hooks).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let code: Vec<&str> = text.lines().filter(|l| !l.trim_start().starts_with("//")).collect();
        if code.iter().any(|l| l.contains("ui.ask") || l.contains("AskUserQuestion")) {
            raise.push(name.clone());
        }
        // A value import: `import type` raises nothing.
        if code.iter().any(|l| l.contains("askPerson") && l.trim_start().starts_with("import ")) {
            import.push(name);
        }
    }
    import.sort();
    assert_eq!(raise, ["ask.ts"]);
    assert_eq!(import, ["host.ts", "ports.ts"]);
}

#[test]
fn only_limit_ts_moves_the_size_warning_and_only_the_command_and_the_pane_use_it() {
    let hooks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh/hooks");
    let (mut post, mut import) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(&hooks).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let code: Vec<&str> = text.lines().filter(|l| !l.trim_start().starts_with("//")).collect();
        if code.iter().any(|l| l.contains("v1/limit")) {
            post.push(name.clone());
        }
        if code.iter().any(|l| l.contains("'./limit'")) {
            assert!(!text.contains("'tool.run'") || name == "register.tsx", "{name} answers tools");
            import.push(name);
        }
    }
    import.sort();
    assert_eq!(post, ["limit.ts"]);
    assert_eq!(import, ["register.tsx", "view.tsx"]);
}
