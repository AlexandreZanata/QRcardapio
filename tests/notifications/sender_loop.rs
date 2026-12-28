//! The endless loop of the sender with a fake sender: providers that never answer, and panics.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::Utc;
use sqlx::SqlitePool;
use tokio::sync::mpsc;
use tokio::time::timeout;

use qrcardapio::application::notifications::send::run_with;
use qrcardapio::domain::notifications::{NotificationKind, PushProvider};
use qrcardapio::infrastructure::database::begin_immediate;
use qrcardapio::infrastructure::web_push::DeliveryResult;

use crate::{ENFORCEMENT, Fixture, enqueue_test_notice, register_browser, sub_endpoint};

const PATIENCE: Duration = Duration::from_secs(10);

/// A real write, which waits when somebody else keeps a write transaction open.
pub async fn write_soon(pool: &SqlitePool) {
    timeout(Duration::from_secs(2), async {
        let mut tx = begin_immediate(pool).await.unwrap();
        sqlx::query("UPDATE establishments SET updated_at = updated_at")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    })
    .await
    .expect("no write transaction may stay open while a notice is being sent");
}

/// One establishment with `count` test notices waiting for each of `providers`.
async fn waiting_notices(f: &Fixture, slug: &str, providers: &[&str], count: usize) {
    let (owner, est) = crate::support::owner(&f.pool, slug).await;
    f.grant_module(&est, &owner.account.id, "delivery").await;
    let now = Utc::now();
    for provider in providers {
        let (device, _) = register_browser(
            &f.pool,
            &est,
            &owner.account.id,
            &sub_endpoint(provider, slug),
            NotificationKind::NewOrder,
            now.timestamp(),
        )
        .await;
        for i in 0..count {
            let key = format!("test:{provider}:{i}");
            assert!(enqueue_test_notice(&f.pool, &est, &device, provider, &key, now).await);
        }
    }
}

#[tokio::test]
async fn three_silent_providers_never_stop_the_fourth() {
    let f = Fixture::new("notify-silent").await;
    // Four notices for each silent provider fill all of their places. Each establishment stays at
    // its own limit of three, so only the limit per provider keeps places free for Google.
    for i in 0..4 {
        waiting_notices(
            &f,
            &format!("silent-{i}"),
            &["mozilla", "apple", "windows"],
            1,
        )
        .await;
    }
    for i in 0..2 {
        waiting_notices(&f, &format!("answers-{i}"), &["google"], 3).await;
    }

    let silent = Arc::new(AtomicUsize::new(0));
    let (delivered, mut deliveries) = mpsc::unbounded_channel();
    let (pool, cat, waiting) = (f.pool.clone(), f.cat.clone(), silent.clone());
    let sender = tokio::spawn(async move {
        run_with(&pool, &cat, ENFORCEMENT, move |notice, _| {
            let (delivered, waiting) = (delivered.clone(), waiting.clone());
            async move {
                if PushProvider::from_endpoint(&notice.endpoint) != Some(PushProvider::Google) {
                    waiting.fetch_add(1, Ordering::SeqCst);
                    return pending().await;
                }
                delivered.send(()).unwrap();
                DeliveryResult::Delivered
            }
        })
        .await;
    });

    // Six Google notices need its four places more than once.
    for i in 0..6 {
        timeout(PATIENCE, deliveries.recv())
            .await
            .unwrap_or_else(|_| panic!("only {i} of 6 Google notices were sent"));
    }
    timeout(PATIENCE, async {
        while silent.load(Ordering::SeqCst) < 12 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("all twelve notices of the silent providers must be waiting");
    write_soon(&f.pool).await;
    sender.abort();
}

#[tokio::test]
async fn a_send_that_panics_gives_its_place_back() {
    let f = Fixture::new("notify-panic").await;
    waiting_notices(&f, "panic-a", &["google"], 3).await;
    waiting_notices(&f, "panic-b", &["google"], 3).await;

    let calls = Arc::new(AtomicUsize::new(0));
    let (delivered, mut deliveries) = mpsc::unbounded_channel();
    let (pool, cat) = (f.pool.clone(), f.cat.clone());
    let sender = tokio::spawn(async move {
        run_with(&pool, &cat, ENFORCEMENT, move |_, _| {
            let (delivered, calls) = (delivered.clone(), calls.clone());
            async move {
                // The first four fill every place of Google at once.
                assert!(calls.fetch_add(1, Ordering::SeqCst) >= 4, "forced panic");
                delivered.send(()).unwrap();
                DeliveryResult::Delivered
            }
        })
        .await;
    });

    timeout(PATIENCE, deliveries.recv())
        .await
        .expect("the fifth notice must be sent after four panics")
        .unwrap();
    sender.abort();
}
