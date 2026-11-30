use std::fs;
use std::path::{Path, PathBuf};

use super::command;

pub(super) fn backup(
    binary: &Path,
    cwd: &Path,
    data_dir: &Path,
    backup_root: &Path,
    origin: &str,
) -> PathBuf {
    assert!(data_dir.starts_with(cwd) && backup_root.starts_with(cwd));
    let stdout = run_script("backup.sh", binary, cwd, data_dir, backup_root, origin);
    assert!(stdout.contains("[backup] Completed safely at"), "{stdout}");

    let mut snapshots = fs::read_dir(backup_root).expect("read backup output directory");
    let snapshot = snapshots
        .next()
        .expect("backup must create a timestamped directory")
        .expect("read backup directory entry")
        .path();
    assert!(snapshots.next().is_none(), "expected one backup snapshot");
    for filename in ["qrcardapio.sqlite", "media.tar.gz", "SHA256SUMS"] {
        assert!(
            snapshot.join(filename).is_file(),
            "backup missing {filename}"
        );
    }
    snapshot
}

pub(super) fn restore(binary: &Path, cwd: &Path, backup: &Path, data_dir: &Path, origin: &str) {
    assert!(backup.starts_with(cwd) && data_dir.starts_with(cwd));
    assert!(
        !data_dir.exists(),
        "restore requires a fresh test data path"
    );
    let stdout = run_script("restore.sh", binary, cwd, data_dir, backup, origin);
    for expected in [
        "qrcardapio.sqlite: OK",
        "media.tar.gz: OK",
        "[restore] Completed cleanly",
    ] {
        assert!(
            stdout.contains(expected),
            "restore missing {expected}: {stdout}"
        );
    }
    assert!(data_dir.join("db/qrcardapio.sqlite").is_file());
    assert!(data_dir.join("media").is_dir());
}

fn run_script(
    script: &str,
    binary: &Path,
    cwd: &Path,
    data_dir: &Path,
    argument: &Path,
    origin: &str,
) -> String {
    let script_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join(script);
    let result = command(&script_path, cwd, data_dir)
        .env("QRCARDAPIO_BIN", binary)
        .env("PUBLIC_BASE_URL", origin)
        .env("RETENTION_DAYS", "0")
        .env("LC_ALL", "C")
        .arg(argument)
        .output()
        .unwrap_or_else(|error| panic!("start {script}: {error}"));
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{script} returned {}\nstdout:\n{stdout}\nstderr:\n{}",
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    stdout.into_owned()
}
