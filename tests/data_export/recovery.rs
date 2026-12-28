//! A job always leaves `running`, and a customer erased during a run leaves no file behind.

use qrcardapio::application::data_export::writer::ExportStep;
use qrcardapio::error::AppError;
use qrcardapio::infrastructure::database::begin_immediate;

use super::*;

/// Refuses to save a job as `ready` while the SQL condition is true.
async fn refuse_ready_while(pool: &sqlx::SqlitePool, condition: &str) {
    sqlx::raw_sql(AssertSqlSafe(format!(
        "CREATE TRIGGER refuse_ready BEFORE UPDATE OF state ON data_export_jobs
         WHEN NEW.state = 'ready' AND {condition}
         BEGIN SELECT RAISE(ABORT, 'refused by the test'); END;"
    )))
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_job_whose_result_was_not_saved_runs_again_without_a_restart() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let (own, est) = owner(&h.pool, "exp-stuck").await;
    let now = Utc::now();
    let job = queue(&h.pool, &est, &own, now).await;

    refuse_ready_while(&h.pool, "1").await;
    assert!(worker::run_next(&h.pool, &cfg, now).await.is_err());
    assert_eq!(state(&h.pool, &est, &job).await, "running");
    sqlx::raw_sql("DROP TRIGGER refuse_ready")
        .execute(&h.pool)
        .await
        .unwrap();

    // The next tick finds the job. It waits like one that failed, or a full disk would use all
    // the attempts in a row.
    let paused = now + Duration::seconds(RETRY_PAUSE_SECONDS - 1);
    for tick in [now, now, paused] {
        assert!(!worker::run_next(&h.pool, &cfg, tick).await.unwrap());
        assert_eq!(state(&h.pool, &est, &job).await, "queued");
    }
    let later = now + Duration::seconds(RETRY_PAUSE_SECONDS);
    assert!(worker::run_next(&h.pool, &cfg, later).await.unwrap());
    assert_eq!(state(&h.pool, &est, &job).await, "ready");
    assert!(export_file(&cfg, &est, &job).exists());
}

#[tokio::test]
async fn a_result_that_is_refused_for_a_moment_is_saved_by_the_same_run() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let (own, est) = owner(&h.pool, "exp-busy").await;
    let now = Utc::now();
    let job = queue(&h.pool, &est, &own, now).await;
    let pool = h.pool.clone();
    let ran = worker::run_next_with(&h.pool, &cfg, now, &|step| {
        let pool = pool.clone();
        Box::pin(async move {
            if step == ExportStep::BeforeClose {
                let until = (Utc::now() + Duration::milliseconds(400)).timestamp_millis();
                let clock = "(julianday('now') - 2440587.5) * 86400000";
                refuse_ready_while(&pool, &format!("{clock} < {until}")).await;
            }
        })
    })
    .await
    .unwrap();
    assert!(ran);
    let row = export_q::get_job_for_est(&h.pool, &est, &job)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((row.state.as_str(), row.attempts), ("ready", 1));
}

/// With nothing to do the worker only reads, so it does not wait for another writer.
#[tokio::test]
async fn an_idle_worker_does_not_take_the_write_lock() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let writer = begin_immediate(&h.pool).await.unwrap();
    assert!(!worker::run_next(&h.pool, &cfg, Utc::now()).await.unwrap());
    writer.rollback().await.unwrap();
}

#[tokio::test]
async fn a_customer_erased_during_a_run_discards_the_job_and_its_file() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let (own, est) = owner(&h.pool, "exp-erase").await;
    let customer = add_customer(&h.pool, &est, "Apagada Durante", "+5511933330003").await;
    let now = Utc::now();
    let job = queue(&h.pool, &est, &own, now).await;
    let file = export_file(&cfg, &est, &job);
    let ran = worker::run_next_with(&h.pool, &cfg, now, &|step| {
        let (pool, est, customer) = (h.pool.clone(), est.clone(), customer.clone());
        let file = file.clone();
        Box::pin(async move {
            if step == ExportStep::BeforeClose {
                let raw = std::fs::read_to_string(&file).unwrap();
                assert!(raw.contains("Apagada Durante"));
                customer_privacy::erase(&pool, &est, &customer, &Utc::now().to_rfc3339())
                    .await
                    .unwrap();
            }
        })
    })
    .await
    .unwrap();
    assert!(ran);
    assert_eq!(state(&h.pool, &est, &job).await, "discarded");
    let left: Vec<PathBuf> = ["", ".tmp"]
        .iter()
        .map(|name| cfg.data_exports_dir().join(name))
        .chain([file.parent().unwrap().to_path_buf()])
        .flat_map(|dir| std::fs::read_dir(dir).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The cause that goes to the log names the kind of failure and nothing of the row or the path.
#[tokio::test]
async fn the_logged_cause_has_no_values() {
    let h = harness(false).await;
    let disk = std::io::Error::new(std::io::ErrorKind::StorageFull, "/data/Maria");
    assert_eq!(data_export::error_class(&disk.into()), "io StorageFull");
    let refused = sqlx::query("SELECT json_extract('{}', 'Maria')")
        .execute(&h.pool)
        .await
        .unwrap_err();
    let refused = AppError::from(refused);
    assert!(refused.to_string().contains("Maria"));
    assert_eq!(data_export::error_class(&refused), "sqlite code 1");
}
