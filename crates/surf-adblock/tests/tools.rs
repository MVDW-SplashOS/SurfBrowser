//! The programs that make the lists and resources Surf comes with.

use std::process::Command;

#[test]
fn the_lists() {
    let out = Command::new(env!("CARGO_BIN_EXE_surf-adblock-lists")).output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), surf_adblock::update::LISTS.len());
}

#[test]
fn the_resources() {
    let tool = || Command::new(env!("CARGO_BIN_EXE_surf-adblock-resources"));
    assert_eq!(tool().output().unwrap().status.code(), Some(2));
    // a uBlock checkout, as small as it can be
    let dir = std::env::temp_dir().join(format!("surf-adblock-tools-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/js")).unwrap();
    std::fs::create_dir_all(dir.join("src/web_accessible_resources")).unwrap();
    std::fs::write(dir.join("src/web_accessible_resources/noop.js"), "(function() {})();").unwrap();
    std::fs::write(
        dir.join("src/js/redirect-resources.js"),
        "export default new Map([\n    [ 'noop.js', {\n        alias: 'noopjs',\n        data: 'text',\n    } ],\n]);\n",
    )
    .unwrap();
    let scriptlet =
        r#"[{ "name": "a.js", "aliases": [], "kind": { "mime": "application/javascript" }, "content": "" }]"#;
    std::fs::write(dir.join("scriptlets.json"), scriptlet).unwrap();
    let run = tool().args([dir.join("scriptlets.json"), dir.clone(), dir.join("out.json")]).output().unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), "2 resources (1 scriptlets, 1 redirect resources)");
    let made: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("out.json")).unwrap()).unwrap();
    assert_eq!(made.as_array().unwrap().len(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}
