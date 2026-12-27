//! A reader that stops early (`skrills validate | head -1`) ends a one-shot
//! command without a panic.

use std::process::{Command, Stdio};

#[test]
fn a_closed_stdout_exits_without_a_panic() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["validate", "--format", "json"][..],
        &["serve", "--list-tools"][..],
    ] {
        // The read end is gone before the command starts, so its first write
        // fails; a pipe closed after spawn would race the output.
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);

        let output = Command::new(env!("CARGO_BIN_EXE_skrills"))
            .args(args)
            .env("HOME", home.path())
            .env_remove("SKRILLS_SKILL_DIR")
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("run skrills");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
        assert_eq!(output.status.code(), Some(141), "{args:?}: {stderr}");
    }
}
