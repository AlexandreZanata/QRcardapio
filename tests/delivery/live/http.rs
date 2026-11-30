use std::time::Duration;

use reqwest::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, ETAG, IF_NONE_MATCH, LOCATION, ORIGIN};
use reqwest::{Client, Response, StatusCode, redirect};
use serde_json::Value;
use uuid::Uuid;

use qrcardapio::application::auth::AuthSuccess;

use super::MENU;

#[derive(Debug, PartialEq)]
pub(super) struct Publication {
    storefront: String,
    catalog: Value,
    manifest: Value,
}

pub(super) struct Http<'a> {
    origin: &'a str,
    client: Client,
}

impl<'a> Http<'a> {
    pub(super) fn new(origin: &'a str) -> Self {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        Self { origin, client }
    }

    pub(super) async fn try_get(&self, path: &str) -> reqwest::Result<Response> {
        self.client.get(self.url(path)).send().await
    }

    pub(super) async fn get(&self, path: &str) -> Response {
        self.try_get(path)
            .await
            .unwrap_or_else(|error| panic!("GET {path}: {error}"))
    }

    pub(super) async fn get_owner(&self, user: &AuthSuccess, path: &str) -> Response {
        self.client
            .get(self.url(path))
            .header(COOKIE, session(user))
            .send()
            .await
            .unwrap_or_else(|error| panic!("authenticated GET {path}: {error}"))
    }

    pub(super) async fn form(
        &self,
        user: &AuthSuccess,
        path: &str,
        fields: &[(&str, &str)],
    ) -> Response {
        let mut fields = fields.to_vec();
        fields.push(("_csrf", &user.csrf_token));
        self.client
            .post(self.url(path))
            .header(COOKIE, session(user))
            .form(&fields)
            .send()
            .await
            .unwrap_or_else(|error| panic!("form POST {path}: {error}"))
    }

    pub(super) async fn json(
        &self,
        path: &str,
        value: &Value,
        key: Option<Uuid>,
        status: StatusCode,
    ) -> Value {
        let mut request = self
            .client
            .post(self.url(path))
            .header(ORIGIN, self.origin)
            .json(value);
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key.to_string());
        }
        let response = request
            .send()
            .await
            .unwrap_or_else(|error| panic!("JSON POST {path}: {error}"));
        assert_status(&response, status);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        response.json().await.unwrap()
    }

    pub(super) async fn publication(&self, storefront: &str, version: i64) -> Publication {
        let menu = self.get(MENU).await;
        assert_status(&menu, StatusCode::OK);
        assert!(menu.text().await.unwrap().contains("data-menu-item"));

        let redirect = self.get(storefront.trim_end_matches('/')).await;
        assert_status(&redirect, StatusCode::MOVED_PERMANENTLY);
        assert_eq!(redirect.headers()[LOCATION], storefront);

        let index = self.get(storefront).await;
        assert_status(&index, StatusCode::OK);
        assert_eq!(
            index.headers()[CACHE_CONTROL],
            "public, max-age=60, stale-while-revalidate=300"
        );
        self.assert_revalidation(storefront, &index).await;
        let html = index.text().await.unwrap();
        assert!(html.contains("id=\"qr-storefront-data\""));
        assert!(html.contains(&format!("href=\"{}{storefront}\"", self.origin)));

        let catalog = self
            .get(&format!("{storefront}catalog.v{version}.json"))
            .await;
        assert_status(&catalog, StatusCode::OK);
        assert_eq!(
            catalog.headers()[CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        let catalog: Value = catalog.json().await.unwrap();
        assert_eq!(catalog["catalog_version"], version);

        let manifest = self.get(&format!("{storefront}manifest.webmanifest")).await;
        assert_status(&manifest, StatusCode::OK);
        assert_eq!(
            manifest.headers()[CONTENT_TYPE],
            "application/manifest+json; charset=utf-8"
        );
        let manifest: Value = manifest.json().await.unwrap();
        assert_eq!(manifest["scope"], storefront);
        assert_eq!(manifest["start_url"], storefront);

        let sw = self.get(&format!("{storefront}sw.js")).await;
        assert_status(&sw, StatusCode::OK);
        assert_eq!(sw.headers()[CACHE_CONTROL], "no-cache");
        assert!(sw.text().await.unwrap().contains(storefront));
        let icon = self.get(&format!("{storefront}icon-192.png")).await;
        assert_status(&icon, StatusCode::OK);
        assert_eq!(icon.headers()[CACHE_CONTROL], "public, max-age=300");
        assert!(
            icon.bytes()
                .await
                .unwrap()
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );

        Publication {
            storefront: html,
            catalog,
            manifest,
        }
    }

    pub(super) async fn tracking(&self, path: &str) -> Value {
        let response = self.get(path).await;
        assert_status(&response, StatusCode::OK);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(
            self.assert_revalidation(path, &response).await.headers()[CACHE_CONTROL],
            "no-store"
        );
        response.json().await.unwrap()
    }

    async fn assert_revalidation(&self, path: &str, initial: &Response) -> Response {
        let conditional = self
            .client
            .get(self.url(path))
            .header(IF_NONE_MATCH, initial.headers()[ETAG].clone())
            .send()
            .await
            .unwrap_or_else(|error| panic!("conditional GET {path}: {error}"));
        assert_status(&conditional, StatusCode::NOT_MODIFIED);
        conditional
    }

    fn url(&self, path: &str) -> String {
        assert!(path.starts_with('/'));
        format!("{}{path}", self.origin)
    }
}

pub(super) fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status(), status, "{}", response.url().path());
}

fn session(user: &AuthSuccess) -> String {
    format!("qr_session={}", user.raw_session_token)
}
