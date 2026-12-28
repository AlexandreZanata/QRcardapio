//! One file that cannot be removed does not hold back the others.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::*;

const TWO_HOURS: StdDuration = StdDuration::from_secs(7_200);

fn make_old(path: &Path) {
    std::fs::File::open(path)
        .unwrap()
        .set_modified(SystemTime::now() - TWO_HOURS)
        .unwrap();
}

/// A folder with something inside: removing it as a file fails.
fn undeletable(path: &Path) {
    std::fs::create_dir_all(path.join("inside")).unwrap();
    make_old(path);
}

#[tokio::test]
async fn a_job_whose_file_cannot_be_removed_does_not_stop_the_sweep() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let now = Utc::now();
    let mut jobs = Vec::new();
    for slug in ["exp-sweep-a", "exp-sweep-b", "exp-sweep-c"] {
        let (own, est) = owner(&h.pool, slug).await;
        let job = queue(&h.pool, &est, &own, now).await;
        assert!(worker::run_next(&h.pool, &cfg, now).await.unwrap());
        jobs.push((est, job));
    }
    let blocked = export_file(&cfg, &jobs[0].0, &jobs[0].1);
    std::fs::remove_file(&blocked).unwrap();
    undeletable(&blocked);
    let orphan = cfg.data_exports_dir().join(&jobs[1].0).join("old.json");
    std::fs::write(&orphan, b"{}").unwrap();
    make_old(&orphan);

    data_export::sweep(&h.pool, &cfg, now + Duration::days(8))
        .await
        .unwrap();
    // Still `ready`, so the next hour tries again. The download is refused by the date.
    assert_eq!(state(&h.pool, &jobs[0].0, &jobs[0].1).await, "ready");
    for (est, job) in &jobs[1..] {
        assert_eq!(state(&h.pool, est, job).await, "expired");
        assert!(!export_file(&cfg, est, job).exists());
    }
    assert!(!orphan.exists());

    std::fs::remove_dir_all(&blocked).unwrap();
    data_export::sweep(&h.pool, &cfg, now + Duration::days(8))
        .await
        .unwrap();
    assert_eq!(state(&h.pool, &jobs[0].0, &jobs[0].1).await, "expired");
}

#[tokio::test]
async fn an_orphan_that_cannot_be_read_or_removed_does_not_stop_the_others() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let base = cfg.data_exports_dir();
    let mut orphans = Vec::new();
    let mut closed = Vec::new();
    // Several of each, because the order of a folder listing is not fixed.
    for number in 0..4 {
        let folder = base.join(format!("est-{number}"));
        for name in ["stuck-a", "stuck-b"] {
            undeletable(&folder.join(name));
        }
        for name in ["old-a.json", "old-b.json"] {
            let orphan = folder.join(name);
            std::fs::write(&orphan, b"{}").unwrap();
            make_old(&orphan);
            orphans.push(orphan);
        }
        let folder = base.join(format!("closed-{number}"));
        std::fs::create_dir_all(folder.join("inside")).unwrap();
        std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o000)).unwrap();
        closed.push(folder);
    }
    let swept = data_export::sweep(&h.pool, &cfg, Utc::now()).await;
    for folder in &closed {
        std::fs::set_permissions(folder, PermissionsExt::from_mode(0o700)).unwrap();
    }
    swept.unwrap();
    for orphan in &orphans {
        assert!(!orphan.exists(), "{}", orphan.display());
    }
}
