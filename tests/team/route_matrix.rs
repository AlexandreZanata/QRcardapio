//! Every dashboard route, sent by each staff role and compared with the operation that opens it.

use std::collections::BTreeSet;
use std::path::Path;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::domain::entitlements::{MemberRole, Operation};

use crate::gate_fixture::{Gate, gate};

const TABLE: &str = include_str!("dashboard_routes.txt");

const REOPEN: &str = "UPDATE table_sessions
     SET state = 'open', closed_at = NULL, closed_by_account_id = NULL, voided_at = NULL
     WHERE id = ? AND state <> 'open'";

struct Route {
    method: &'static str,
    path: &'static str,
    /// `None` opens the route to every member.
    operations: Option<Vec<Operation>>,
    fields: &'static str,
}

impl Route {
    fn permits(&self, role: MemberRole) -> bool {
        self.operations
            .as_ref()
            .is_none_or(|ops| ops.iter().any(|op| op.permits(role)))
    }
}

fn routes() -> Vec<Route> {
    TABLE
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut columns = line.split(' ');
            let mut next = || {
                columns
                    .next()
                    .unwrap_or_else(|| panic!("short row: {line}"))
            };
            Route {
                method: next(),
                path: next(),
                operations: match next() {
                    "*" => None,
                    names => Some(
                        names
                            .split(',')
                            .map(|name| {
                                Operation::ALL
                                    .into_iter()
                                    .find(|op| op.as_str() == name)
                                    .unwrap_or_else(|| panic!("unknown operation {name}"))
                            })
                            .collect(),
                    ),
                },
                fields: next(),
            }
        })
        .collect()
}

/// Fills the path with rows that exist, so a missing row never hides a missing role check.
fn address(path: &str, gate: &Gate) -> String {
    let own = [
        ("/dashboard/categories/{id}", &gate.category),
        ("/dashboard/products/{id}", &gate.product),
        ("/dashboard/preview/produto/{id}", &gate.product),
        ("/dashboard/kitchen/products/{id}", &gate.product),
        ("/dashboard/kitchen/stations/{id}", &gate.station),
        ("/dashboard/kitchen/display/{station_id}", &gate.station),
        ("/dashboard/ocr/{id}", &gate.import),
        ("/dashboard/tables/orders/{order_id}", &gate.table_order),
        ("/dashboard/tables/sessions/{session_id}", &gate.session),
        ("/dashboard/tables/{id}", &gate.table),
        ("/dashboard/pos/sessions/{id}", &gate.cash_session),
        ("/dashboard/delivery/orders/{id}", &gate.delivery_order),
        ("/dashboard/integrations/orders/{id}", &gate.external_order),
    ];
    let table_order = "/dashboard/tables/sessions/{session_id}/orders/{order_id}";
    let path = match path.strip_prefix(table_order) {
        Some(rest) => {
            let rest = rest.replace("{payment_id}", &gate.payment);
            let order = &gate.table_order;
            format!("/dashboard/tables/sessions/{{session_id}}/orders/{order}{rest}")
        }
        None => path.to_owned(),
    };
    let mut out = path.clone();
    for (prefix, id) in own {
        if let Some(rest) = path.strip_prefix(prefix) {
            out = format!("{}{id}{rest}", &prefix[..prefix.find('{').unwrap()]);
        }
    }
    while let (Some(open), Some(close)) = (out.find('{'), out.find('}')) {
        out.replace_range(open..=close, "0198a0a0-0000-7000-8000-000000000000");
    }
    out
}

async fn send(gate: &Gate, login: &AuthSuccess, route: &Route) -> StatusCode {
    let mut request = Request::builder()
        .method(route.method)
        .uri(address(route.path, gate))
        .header(
            header::COOKIE,
            format!("qr_session={}", login.raw_session_token),
        );
    // Changing the unit renews the token.
    let csrf: String = sqlx::query_scalar(
        "SELECT csrf_token FROM sessions WHERE account_id = ? ORDER BY rowid DESC LIMIT 1",
    )
    .bind(&login.account.id)
    .fetch_one(&gate.pool)
    .await
    .unwrap();
    let body = match (route.method, route.fields) {
        ("GET", _) => String::new(),
        (_, "multipart") => {
            request = request.header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=BOUNDARY",
            );
            format!(
                "--BOUNDARY\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{csrf}\r\n--BOUNDARY--\r\n"
            )
        }
        (_, "json") => {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", &csrf);
            serde_json::json!({
                "_csrf": csrf,
                "endpoint": "https://push.example.test/1",
                "p256dh": "a",
                "auth": "a",
            })
            .to_string()
        }
        (_, fields) => {
            request = request.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            match fields {
                "-" => format!("_csrf={csrf}"),
                fields => format!("_csrf={csrf}&{}", fields.replace("{est}", &gate.est)),
            }
        }
    };
    gate.app
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn every_dashboard_route_follows_the_authorization_rules() {
    let gate = gate("matrix").await;
    let routes = routes();
    let mut wrong = Vec::new();
    // Refusals first: an allowed request may change the rows the others need.
    for allowed in [false, true] {
        for route in &routes {
            for (role, login) in &gate.staff {
                if route.permits(*role) != allowed {
                    continue;
                }
                // Closing and voiding are routes too: each request finds the session open.
                sqlx::query(REOPEN)
                    .bind(&gate.session)
                    .execute(&gate.pool)
                    .await
                    .unwrap();
                let status = send(&gate, login, route).await;
                if (status == StatusCode::FORBIDDEN) == allowed {
                    wrong.push(format!(
                        "{} {} as {}: {status}, expected {}",
                        route.method,
                        route.path,
                        role.as_str(),
                        if allowed { "access" } else { "403" }
                    ));
                }
            }
        }
    }
    // The refusals above come from the role and not from a missing module: the owner gets in.
    for route in routes.iter().filter(|r| r.method == "GET") {
        if send(&gate, &gate.owner, route).await == StatusCode::FORBIDDEN {
            wrong.push(format!("GET {} as owner: 403", route.path));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A new route must state who may open it.
#[test]
fn the_table_lists_every_declared_dashboard_route() {
    let mut declared = BTreeSet::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    collect(&root, &mut declared);
    let listed: BTreeSet<String> = routes()
        .iter()
        .map(|route| format!("{} {}", route.method, route.path))
        .collect();
    let missing: Vec<_> = declared.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&declared).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "missing in dashboard_routes.txt: {missing:#?}\nnot declared any more: {stale:#?}"
    );
}

fn collect(dir: &Path, declared: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, declared);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            declared_in(&std::fs::read_to_string(path).unwrap(), declared);
        }
    }
}

fn declared_in(source: &str, declared: &mut BTreeSet<String>) {
    for call in source.split(".route(").skip(1) {
        let Some(rest) = call.trim_start().strip_prefix('"') else {
            continue;
        };
        let (path, rest) = rest.split_once('"').unwrap();
        if !["/dashboard", "/onboarding", "/account"]
            .iter()
            .any(|prefix| path.starts_with(prefix))
        {
            continue;
        }
        let mut depth = 1;
        let end = rest
            .find(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                depth == 0
            })
            .unwrap();
        for method in ["get", "post", "put", "patch", "delete"] {
            let call = format!("{method}(");
            if rest[..end]
                .match_indices(&call)
                .any(|(at, _)| !rest[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
            {
                declared.insert(format!("{} {path}", method.to_uppercase()));
            }
        }
    }
}
