#[path = "../../tests/cli_stdio.rs"]
mod cli_stdio;

#[tokio::test]
async fn invalid_explicit_server_options_exit_before_gui_setup() {
    for args in [&["serve", "--data-dir"][..], &["--port", "invalid"]] {
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_seeagents-desktop"))
                .args(args)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("server option reached GUI startup")
        .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .starts_with("seeagents: ")
        );
    }
}
