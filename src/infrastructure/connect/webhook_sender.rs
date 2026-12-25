//! SSRF-safe outbound HTTP sender for signed QR Connect webhooks. The dispatcher bounds how many
//! sends run at once.

use std::sync::Arc;
use std::time::Duration;

use reqwest::{Client, header};

use super::ssrf::{HostResolver, SystemResolver, validate_and_resolve};
use crate::config::ConnectWebhookKey;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookDeliveryOutcome {
    Delivered {
        status_code: i64,
    },
    RetryableFailure {
        status_code: Option<i64>,
        error_code: &'static str,
    },
    SsrfBlocked {
        error_code: &'static str,
    },
}

pub struct OutboundWebhook<'a> {
    pub delivery_id: &'a str,
    pub event_type: &'a str,
    pub url: &'a str,
    pub establishment_id: &'a str,
    pub endpoint_id: &'a str,
    pub secret_version: i64,
    pub previous_secret_version: Option<i64>,
    pub timestamp: i64,
    pub body: &'a [u8],
}

#[derive(Clone)]
pub struct WebhookSender {
    key: ConnectWebhookKey,
    resolver: Arc<dyn HostResolver>,
    allow_loopback_http: bool,
}

impl WebhookSender {
    pub fn new(key: ConnectWebhookKey) -> Self {
        Self {
            key,
            resolver: Arc::new(SystemResolver),
            allow_loopback_http: false,
        }
    }

    /// Test-only constructor allowing plain HTTP loopback targets without environment flags.
    #[doc(hidden)]
    pub fn for_loopback_tests(key: ConnectWebhookKey, resolver: Arc<dyn HostResolver>) -> Self {
        Self {
            key,
            resolver,
            allow_loopback_http: true,
        }
    }

    /// Test-only resolver override keeping strict HTTPS and SSRF rules enabled.
    #[doc(hidden)]
    pub fn with_resolver(mut self, resolver: Arc<dyn HostResolver>) -> Self {
        self.resolver = resolver;
        self
    }

    pub async fn send(&self, request: OutboundWebhook<'_>) -> WebhookDeliveryOutcome {
        let target = match validate_and_resolve(
            request.url,
            self.resolver.as_ref(),
            self.allow_loopback_http,
        )
        .await
        {
            Ok(target) => target,
            Err(error_code) => {
                return if error_code == "connect.error.webhook_host_unresolved" {
                    WebhookDeliveryOutcome::RetryableFailure {
                        status_code: None,
                        error_code,
                    }
                } else {
                    WebhookDeliveryOutcome::SsrfBlocked { error_code }
                };
            }
        };

        let client = match Client::builder()
            .https_only(!self.allow_loopback_http)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .resolve_to_addrs(&target.host, &target.pinned_addrs)
            .build()
        {
            Ok(client) => client,
            Err(_) => {
                return WebhookDeliveryOutcome::RetryableFailure {
                    status_code: None,
                    error_code: "connect.webhook.client_error",
                };
            }
        };

        let current_secret = self.key.derive_endpoint_secret(
            request.establishment_id,
            request.endpoint_id,
            request.secret_version,
        );
        let previous_secret = request.previous_secret_version.map(|ver| {
            self.key
                .derive_endpoint_secret(request.establishment_id, request.endpoint_id, ver)
        });
        let signature = ConnectWebhookKey::signature_header(
            &current_secret,
            previous_secret.as_deref(),
            request.timestamp,
            request.body,
        );

        let mut response = match client
            .post(target.url)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::USER_AGENT, "QRCardapio-Connect-Webhooks/1")
            .header("x-qrcardapio-delivery", request.delivery_id)
            .header("x-qrcardapio-event", request.event_type)
            .header("x-qrcardapio-timestamp", request.timestamp.to_string())
            .header("x-qrcardapio-signature", signature)
            .body(request.body.to_vec())
            .send()
            .await
        {
            Ok(response) => response,
            Err(err) => {
                let error_code = if err.is_timeout() {
                    "connect.webhook.timeout"
                } else {
                    "connect.webhook.network_error"
                };
                return WebhookDeliveryOutcome::RetryableFailure {
                    status_code: None,
                    error_code,
                };
            }
        };

        let status = response.status();
        // Drain at most 1 KiB and drop the response immediately.
        let mut drained = 0usize;
        while drained < MAX_RESPONSE_BYTES {
            match response.chunk().await {
                Ok(Some(chunk)) => drained = drained.saturating_add(chunk.len()),
                Ok(None) | Err(_) => break,
            }
        }
        drop(response);

        let code = i64::from(status.as_u16());
        if status.is_success() {
            WebhookDeliveryOutcome::Delivered { status_code: code }
        } else {
            WebhookDeliveryOutcome::RetryableFailure {
                status_code: Some(code),
                error_code: "connect.webhook.non_2xx",
            }
        }
    }
}
