use std::fs::{self, File};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{command, http::Http};

pub(super) struct Server {
    child: Child,
    log: PathBuf,
}

impl Server {
    pub(super) fn start(
        binary: &Path,
        cwd: &Path,
        data_dir: &Path,
        address: SocketAddr,
        origin: &str,
    ) -> Self {
        let log = cwd.join("server.log");
        let output = File::create(&log).unwrap();
        let child = command(binary, cwd, data_dir)
            .env("BIND_ADDR", address.to_string())
            .env("PUBLIC_BASE_URL", origin)
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .expect("start the QR Cardápio server");
        Self { child, log }
    }

    pub(super) async fn wait_ready(&mut self, http: &Http<'_>) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("server exited before readiness ({status}): {}", self.logs());
            }
            if status_is(http, "/healthz", "ok").await && status_is(http, "/readyz", "ready").await
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("server did not become ready: {}", self.logs());
    }

    fn logs(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn status_is(http: &Http<'_>, path: &str, expected: &str) -> bool {
    let Ok(response) = http.try_get(path).await else {
        return false;
    };
    response.status().is_success()
        && response
            .json::<Value>()
            .await
            .is_ok_and(|body| body["status"] == expected)
}
