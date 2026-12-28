//! What the owner reads on the settings and hours pages after each action.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use tempfile::TempDir;
use tower::ServiceExt;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::register_owner;
use qrcardapio::application::establishments::{CreateEstablishmentInput, create_establishment};
use qrcardapio::application::menu_profile::load_profile;
use qrcardapio::application::publishing::{PublishLocks, publish_establishment};
use qrcardapio::config::{Config, DbSynchronous, LogFormat};
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::init_pool;
use qrcardapio::infrastructure::security::PasswordService;

const SETTINGS: &str = "/dashboard/settings";
const HOURS: &str = "/dashboard/hours";

struct Panel {
    _dir: TempDir,
    cfg: Config,
    pool: sqlx::SqlitePool,
    app: axum::Router,
    est_id: String,
    session: String,
    csrf: String,
}

impl Panel {
    async fn open(slug: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let cfg = Config {
            payments: Default::default(),
            asaas: None,
            mcp_enabled: false,
            connect_webhook_key: None,
            custom_domain_ipv4: None,
            google: None,
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            public_base_url: "https://qrcardapio.com.br".into(),
            data_dir: dir.path().join("data"),
            static_dir: dir.path().join("static"),
            db_max_connections: 4,
            db_synchronous: DbSynchronous::Full,
            cookie_secure: false,
            trust_proxy: false,
            log_format: LogFormat::Pretty,
            log_level: "warn".into(),
        };
        let pool = init_pool(&cfg).await.unwrap();
        let owner = register_owner(
            &pool,
            &PasswordService::new(),
            &format!("{slug}@example.com"),
            "StrongPass!123",
            "StrongPass!123",
            Locale::PtBr,
        )
        .await
        .unwrap();
        let est = create_establishment(
            &pool,
            &owner.account.id,
            CreateEstablishmentInput {
                name: "Casa do Sabor",
                slug,
                description: "",
                accent_color: "#263BE8",
            },
        )
        .await
        .unwrap();
        Self {
            _dir: dir,
            app: build_router(AppState::new(cfg.clone(), pool.clone())),
            cfg,
            pool,
            est_id: est.id,
            session: owner.raw_session_token,
            csrf: owner.csrf_token,
        }
    }

    async fn post(&self, path: &str, fields: &str) -> Response {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("qr_session={}", self.session))
            .body(Body::from(format!("_csrf={}&{fields}", self.csrf)))
            .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    /// Follows the redirect of `response` like a browser. Returns the address and the page.
    async fn land(&self, response: Response) -> (String, String) {
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        let flash = response.headers()[header::SET_COOKIE].to_str().unwrap();
        let flash = flash.split(';').next().unwrap();
        (location.to_owned(), self.page(location, flash).await)
    }

    async fn page(&self, path: &str, cookie: &str) -> String {
        let request = Request::get(path)
            .header(
                header::COOKIE,
                format!("qr_session={}; {cookie}", self.session),
            )
            .body(Body::empty())
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        text(response).await
    }
}

async fn text(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The first element of `page` that has `id`, up to its `>`.
fn tag<'a>(page: &'a str, id: &str) -> &'a str {
    let at = page.find(&format!("id=\"{id}\"")).unwrap();
    let start = page[..at].rfind('<').unwrap();
    &page[start..start + page[start..].find('>').unwrap()]
}

#[tokio::test]
async fn an_address_error_stands_beside_its_field_and_takes_the_focus() {
    let panel = Panel::open("endereco").await;
    let response = panel
        .post(
            "/dashboard/settings/menu-info",
            "show_address=1&street=Rua+das+Flores&street_number=&neighborhood=Centro&city=&uf=MS&cep=7900",
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = text(response).await;
    assert!(page.contains("Nada foi salvo ainda. Corrija os campos marcados abaixo."));
    for (field, message) in [
        (
            "street_number",
            Some("Informe o número. Se não houver, escreva S/N."),
        ),
        ("city", Some("Informe a cidade.")),
        ("cep", Some("O CEP tem 8 números, como 79002-330.")),
        ("street", None),
        ("complement", None),
        ("neighborhood", None),
        ("uf", None),
    ] {
        let input = tag(&page, &format!("addr-{field}"));
        let error_id = format!("addr-{field}-error");
        assert_eq!(input.contains("aria-invalid=\"true\""), message.is_some());
        assert_eq!(input.contains(&error_id), message.is_some());
        assert_eq!(input.contains("autofocus"), field == "street_number");
        assert_eq!(
            page.contains(&format!("id=\"{error_id}\"")),
            message.is_some()
        );
        if let Some(message) = message {
            assert!(tag(&page, &error_id).len() < 200);
            assert!(page.contains(&format!(">{message}</p>")), "{field}");
        }
    }
    // The answers stay in the form and nothing was saved.
    assert!(tag(&page, "addr-street").contains("value=\"Rua das Flores\""));
    let stored = load_profile(&panel.pool, &panel.est_id).await.unwrap();
    assert!(!stored.show_address && stored.street.is_empty());
}

#[tokio::test]
async fn the_answer_to_saved_menu_options_opens_where_its_message_is() {
    let panel = Panel::open("opcoes").await;
    let response = panel
        .post(
            "/dashboard/settings/menu-info",
            "show_address=1&street=Rua+das+Flores&street_number=10&neighborhood=Centro&city=Campo+Grande&uf=MS&cep=79002330",
        )
        .await;
    let (location, page) = panel.land(response).await;
    assert_eq!(location, SETTINGS);
    let message = page.find("Opções do cardápio salvas.").unwrap();
    assert!(message < page.find("<h1").unwrap());
    // The postal code is shown the way people write it.
    assert!(tag(&page, "addr-cep").contains("value=\"79002-330\""));

    let response = panel.post("/dashboard/settings/cover/remove", "").await;
    let (location, page) = panel.land(response).await;
    assert_eq!(location, SETTINGS);
    assert!(page.contains(
        "Capa removida. Publique o cardápio para voltar a usar a primeira foto dos produtos."
    ));
    // The guide of the cover field speaks about the cover, not about the logo.
    let field = &page[page.find("id=\"menu-cover\"").unwrap()..];
    let field = &field[..field.find("</section>").unwrap()];
    assert!(field.contains("guide.cover") && !field.contains("guide.logo"));
}

#[tokio::test]
async fn hours_page_confirms_the_pause_and_asks_for_the_publication_once() {
    const TO_PUBLISH: &str = "Horários atualizados. Publique o cardápio";
    const PENDING: &str = "Há mudanças no cardápio que ainda não foram publicadas.";
    let panel = Panel::open("pausa").await;
    let response = panel.post("/dashboard/hours/pause", "duration=15").await;
    let (location, page) = panel.land(response).await;
    assert_eq!(location, HOURS);
    assert!(page.contains("Atendimento em pausa.") && !page.contains("Horários salvos."));
    let response = panel
        .post("/dashboard/hours/pause", "duration=resume")
        .await;
    let (_, page) = panel.land(response).await;
    assert!(page.contains("Atendimento retomado.") && !page.contains("Horários salvos."));

    // A published menu that shows the service modes, and a change of them.
    panel
        .post("/dashboard/settings/menu-info", "show_service_modes=1")
        .await;
    publish_establishment(
        &panel.pool,
        &panel.cfg,
        &PublishLocks::default(),
        &panel.est_id,
    )
    .await
    .unwrap();
    assert!(!panel.page(HOURS, "").await.contains(PENDING));
    let response = panel
        .post(
            HOURS,
            "time_zone=America/Cuiaba&pickup=1&minimum=0,00&acceptance_minutes=10",
        )
        .await;
    let (_, page) = panel.land(response).await;
    assert_eq!(page.matches(TO_PUBLISH).count(), 1);
    assert!(!page.contains(PENDING));
    // Later visits have the neutral reminder, because any other change can be the pending one.
    let page = panel.page(HOURS, "").await;
    assert!(page.contains(PENDING) && !page.contains(TO_PUBLISH));
    assert!(page.contains("class=\"alert alert-warn\""));
}
