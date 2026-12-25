//! Single source of truth for implemented `/api/v1/*` routes and OpenAPI 3.1 generation.

use serde_json::{Map, Value, json};

use crate::domain::connect::ConnectScope;

/// Handlers are chosen by an exhaustive match on this enum when the router is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiOperation {
    GetOpenApi,
    GetEstablishment,
    ListCatalog,
    ListOrders,
    GetOrder,
    ListPayments,
    GetPayment,
}

impl ApiOperation {
    pub const fn id(self) -> &'static str {
        match self {
            Self::GetOpenApi => "getOpenApi",
            Self::GetEstablishment => "getEstablishment",
            Self::ListCatalog => "listCatalog",
            Self::ListOrders => "listOrders",
            Self::GetOrder => "getOrder",
            Self::ListPayments => "listPayments",
            Self::GetPayment => "getPayment",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ApiRouteSpec {
    pub method: &'static str,
    pub path: &'static str,
    pub operation: ApiOperation,
    pub summary: &'static str,
    pub required_scope: Option<ConnectScope>,
}

/// Every implemented `/api/v1/*` endpoint. The router, the scope check and the OpenAPI document
/// all read this list.
pub const API_ROUTES: &[ApiRouteSpec] = &[
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/openapi.json",
        operation: ApiOperation::GetOpenApi,
        summary: "Retrieve OpenAPI 3.1 document for implemented QR Connect endpoints.",
        required_scope: None,
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/establishment",
        operation: ApiOperation::GetEstablishment,
        summary: "Read the authenticated establishment public profile.",
        required_scope: Some(ConnectScope::CatalogRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/catalog",
        operation: ApiOperation::ListCatalog,
        summary: "Read categories, cursor-paginated products, variations, and add-on groups.",
        required_scope: Some(ConnectScope::CatalogRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/orders",
        operation: ApiOperation::ListOrders,
        summary: "List cursor-paginated orders without consumer personal data.",
        required_scope: Some(ConnectScope::OrdersRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/orders/{id}",
        operation: ApiOperation::GetOrder,
        summary: "Read a single order and its items without consumer personal data.",
        required_scope: Some(ConnectScope::OrdersRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/payments",
        operation: ApiOperation::ListPayments,
        summary: "List cursor-paginated order payments without consumer personal data.",
        required_scope: Some(ConnectScope::PaymentsRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/payments/{id}",
        operation: ApiOperation::GetPayment,
        summary: "Read a single order payment without consumer personal data.",
        required_scope: Some(ConnectScope::PaymentsRead),
    },
];

/// Finds the route that Axum matched.
pub fn route_spec(path: &str) -> Option<&'static ApiRouteSpec> {
    API_ROUTES.iter().find(|spec| spec.path == path)
}

/// Generates the OpenAPI 3.1.0 document strictly from `API_ROUTES`.
pub fn generate_openapi(base_url: &str) -> Value {
    let mut paths = Map::new();
    for spec in API_ROUTES {
        let mut op = Map::new();
        op.insert("operationId".into(), json!(spec.operation.id()));
        op.insert("summary".into(), json!(spec.summary));
        op.insert("security".into(), json!([{ "bearerAuth": [] }]));
        if let Some(scope) = spec.required_scope {
            op.insert("x-required-scope".into(), json!(scope.as_str()));
        }
        let mut params = Vec::new();
        if spec.path.contains("{id}") {
            params.push(json!({
                "name": "id",
                "in": "path",
                "required": true,
                "schema": { "type": "string" }
            }));
        }
        if matches!(
            spec.path,
            "/api/v1/catalog" | "/api/v1/orders" | "/api/v1/payments"
        ) {
            params.push(json!({
                "name": "limit",
                "in": "query",
                "required": false,
                "schema": { "type": "integer", "minimum": 1, "maximum": 100, "default": 50 }
            }));
            params.push(json!({
                "name": "cursor",
                "in": "query",
                "required": false,
                "schema": { "type": "string" }
            }));
        }
        if spec.path == "/api/v1/orders" {
            params.push(json!({
                "name": "state",
                "in": "query",
                "required": false,
                "schema": { "type": "string" }
            }));
        }
        if spec.path == "/api/v1/payments" {
            params.push(json!({
                "name": "order_id",
                "in": "query",
                "required": false,
                "schema": { "type": "string" }
            }));
        }
        if !params.is_empty() {
            op.insert("parameters".into(), Value::Array(params));
        }
        op.insert(
            "responses".into(),
            json!({
                "200": { "description": "OK" },
                "401": { "description": "Missing, invalid, revoked, or expired credential" },
                "403": { "description": "Lifecycle unavailable, suspended, not entitled, or missing scope" },
                "404": { "description": "Resource not found in this establishment" },
                "422": { "description": "Invalid query parameter" },
                "429": { "description": "Rate limit exceeded (includes Retry-After header)" }
            }),
        );

        let entry = paths
            .entry(spec.path.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(methods) = entry {
            methods.insert(spec.method.to_ascii_lowercase(), Value::Object(op));
        }
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "QR Cardapio Connect API",
            "version": "1.0.0",
            "description": "Versioned read-only REST API for QR Connect. Monetary values are integer centavos. No consumer personal data is exposed."
        },
        "servers": [{ "url": base_url.trim_end_matches('/') }],
        "components": {
            "securitySchemes": {
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                }
            }
        },
        "paths": paths
    })
}
