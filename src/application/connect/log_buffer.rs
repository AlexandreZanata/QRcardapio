//! Bounded in-memory buffer that batches `/api/v1/*` request metadata writes.

use std::sync::Arc;

use sqlx::SqlitePool;
use tokio::sync::{Mutex, mpsc};

use crate::error::AppResult;
use crate::infrastructure::database::queries::connect_logs::{self, NewRequestLog};

const BUFFER_CAPACITY: usize = 1024;
const MAX_FLUSH_BATCH: usize = 200;

#[derive(Clone)]
pub struct ConnectLogBuffer {
    tx: mpsc::Sender<NewRequestLog>,
    rx: Arc<Mutex<mpsc::Receiver<NewRequestLog>>>,
}

impl Default for ConnectLogBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectLogBuffer {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel(BUFFER_CAPACITY);
        Self {
            tx,
            rx: Arc::new(Mutex::new(rx)),
        }
    }

    /// Non-blocking enqueue so API handlers never wait on a request-log write transaction.
    pub fn record(&self, entry: NewRequestLog) {
        if let Err(err) = self.tx.try_send(entry) {
            tracing::debug!(error = %err, "connect request log buffer full; dropping entry");
        }
    }

    /// Writes what is queued now, one transaction per batch. Rows queued meanwhile wait for the
    /// next call.
    pub async fn flush(&self, pool: &SqlitePool) -> AppResult<usize> {
        let mut rx = self.rx.lock().await;
        let queued = rx.len();
        let mut batch = Vec::with_capacity(queued.min(MAX_FLUSH_BATCH));
        for done in 1..=queued {
            if let Ok(entry) = rx.try_recv() {
                batch.push(entry);
            }
            if batch.len() == MAX_FLUSH_BATCH || done == queued {
                connect_logs::insert_batch(pool, &batch).await?;
                batch.clear();
            }
        }
        Ok(queued)
    }
}
