use std::process::Command;
use trellis::daemon::SocketPaths;

const SOCKET_MODE_ENV: &str = "TRELLIS_TEST_TMPDIR_SOCKET_MODE";
const DARWIN_SOCKET_PATH_MAX: usize = 103;

/// Re-run exactly the named test with each temporary root, without changing
/// the environment of any concurrent test.
pub fn run_with_short_and_long_tmpdir(test: &str) {
    let short = tempfile::tempdir_in("/tmp").unwrap();
    let long = short.path().join("long-tmpdir-".repeat(10));
    std::fs::create_dir(&long).unwrap();
    for (tmpdir, mode) in [(short.path(), "primary"), (long.as_path(), "fallback")] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--color", "never"])
            .env("TMPDIR", tmpdir)
            .env(SOCKET_MODE_ENV, mode)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "{test} with {mode} socket under TMPDIR={}: {}\n{stdout}\n{}",
            tmpdir.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Assert the actual fixture path length before fallback and the mode chosen
/// by production. The long root also exceeds Linux's limit, so the same
/// regression exercises fallback on both platforms.
pub fn assert_requested_socket_mode(paths: &SocketPaths) {
    let Ok(mode) = std::env::var(SOCKET_MODE_ENV) else {
        return;
    };
    let fallback = match mode.as_str() {
        "primary" => false,
        "fallback" => true,
        _ => panic!("unknown socket mode {mode:?}"),
    };
    let primary = paths.run.join("daemon.sock");
    let len = primary.as_os_str().as_encoded_bytes().len();
    assert_eq!(
        len > DARWIN_SOCKET_PATH_MAX,
        fallback,
        "{primary:?} is {len} bytes; expected {mode} at Darwin's {DARWIN_SOCKET_PATH_MAX}-byte limit"
    );
    assert_eq!(
        paths.private_dir().is_some(),
        fallback,
        "{mode} expected for {primary:?}, selected {:?}",
        paths.socket
    );
}
