use std::env;
use std::fs::{self, File};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tokio::process::{Child, Command};

const NATIVE_CADDYFILE: &str = include_str!("../../../deploy/vps/qrcardapio.caddy.example");
const COMPOSE_CADDYFILE: &str = include_str!("../../../Caddyfile");
const READY_PATH: &str = "/__qrc_delivery_proxy_ready";
const READY_BODY: &str = "qrc-delivery-proxy-ready";

pub(super) struct Proxy {
    _child: Child,
    _dir: TempDir,
    origin: String,
}

impl Proxy {
    pub(super) async fn start(
        root: &Path,
        upstream: SocketAddr,
        static_dir: &Path,
    ) -> Option<Self> {
        let binary = env::var_os("QR_DELIVERY_SMOKE_CADDY")?;
        assert!(
            Path::new(&binary).is_absolute(),
            "QR_DELIVERY_SMOKE_CADDY must be an absolute path"
        );
        let mode = env::var("QR_DELIVERY_SMOKE_PROXY_MODE").unwrap_or_else(|_| "native".into());
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("reserve Caddy port");
        let address = socket.local_addr().expect("get Caddy address");
        let origin = format!("http://{address}");
        let dir = tempfile::tempdir().expect("create isolated Caddy directory");
        let config_path = dir.path().join("Caddyfile");
        let log_path = dir.path().join("caddy.log");
        let config = proxy_config(&mode, &origin, root, upstream, static_dir);
        fs::write(&config_path, config).expect("write isolated Caddyfile");
        let log = File::create(&log_path).expect("open Caddy startup log");
        let mut command = Command::new(binary);
        command
            .current_dir(dir.path())
            .env_clear()
            .args(["run", "--adapter", "caddyfile", "--config"])
            .arg(&config_path)
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .kill_on_drop(true);
        drop(socket);
        let mut child = command.spawn().expect("start requested Caddy executable");

        let probe = format!("{origin}{READY_PATH}");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(250))
            .build()
            .expect("build Caddy readiness client");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait().expect("check Caddy process") {
                let details = fs::read_to_string(&log_path).unwrap_or_default();
                panic!("Caddy exited with {status} during {mode} startup: {details}");
            }
            if let Ok(response) = client.get(&probe).send().await
                && response.status().is_success()
                && response.text().await.is_ok_and(|body| body == READY_BODY)
            {
                return Some(Self {
                    _child: child,
                    _dir: dir,
                    origin,
                });
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let details = fs::read_to_string(&log_path).unwrap_or_default();
        panic!("Caddy did not become ready in {mode} mode: {details}");
    }

    pub(super) fn origin(&self) -> &str {
        &self.origin
    }
}

fn caddy_path(path: &Path) -> String {
    serde_json::to_string(path).expect("encode a UTF-8 fixture path for Caddy")
}

fn proxy_config(
    mode: &str,
    origin: &str,
    root: &Path,
    upstream: SocketAddr,
    static_dir: &Path,
) -> String {
    // Snippets in front of the site, which imports them.
    let mut snippets = String::new();
    let body = match mode {
        "native" => NATIVE_CADDYFILE
            .split_once("\nqrcardapio.com.br {")
            .expect("native primary site")
            .1
            .split_once("\nwww.qrcardapio.com.br {")
            .expect("native www site")
            .0
            .strip_prefix("\n\timport qrcardapio_tls\n")
            .expect("native TLS import")
            .replace("127.0.0.1:8090", &upstream.to_string())
            .replace("/opt/qrcardapio/current/static", &caddy_path(static_dir)),
        "compose" => {
            let (before, site) = COMPOSE_CADDYFILE
                .split_once("{$DOMAIN::80} {")
                .expect("Compose site");
            snippets = before.replace("/srv/static", &caddy_path(static_dir));
            site.replace("app:8080", &upstream.to_string())
                .replace("/srv/static", &caddy_path(static_dir))
                .replace(
                    "/srv/published/.tmp",
                    &caddy_path(&root.join("published/.tmp")),
                )
                .replace("/srv/published", &caddy_path(&root.join("published")))
                .replace(
                    "/srv/storefronts/.tmp",
                    &caddy_path(&root.join("storefronts/.tmp")),
                )
                .replace("/srv/storefronts", &caddy_path(&root.join("storefronts")))
        }
        _ => panic!("QR_DELIVERY_SMOKE_PROXY_MODE must be native or compose"),
    };

    let body = body.trim_end().strip_suffix('}').expect("Caddy site end");
    format!(
        "{{\n\tadmin off\n\tauto_https off\n}}\n{snippets}{origin} {{\n\tbind 127.0.0.1\n\thandle {READY_PATH} {{\n\t\trespond \"{READY_BODY}\" 200\n\t}}\n{body}}}\n"
    )
}
