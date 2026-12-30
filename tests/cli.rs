use std::process::Command;

#[test]
fn installed_cli_describes_itself_without_initializing_state() {
    let dir = tempfile::tempdir().unwrap();
    let run = |arg: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_zato"))
            .current_dir(dir.path())
            .arg(arg)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let version = concat!("zato ", env!("CARGO_PKG_VERSION"), "\n");
    assert_eq!(run("--version"), version);
    assert_eq!(run("-V"), version);
    let help = run("--help");
    assert_eq!(help, run("-h"));
    assert!(help.starts_with(version));
    assert!(help.contains("zato init state") && help.contains("zato start state"));
    let no_args = Command::new(env!("CARGO_BIN_EXE_zato"))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!no_args.status.success());
    assert_eq!(no_args.stderr, help.as_bytes());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
