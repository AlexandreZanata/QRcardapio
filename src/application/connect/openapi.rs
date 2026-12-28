//! Single source of truth for implemented `/api/v1/*` routes and OpenAPI 3.1 generation.

use serde_json::{Map, Value, json};

use super::openapi_schemas;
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
    CreateProduct,
    ImportCatalog,
    PatchProduct,
    DeleteProduct,
    CreateCategory,
    PatchCategory,
    PatchVariation,
    PatchOption,
    PublishCatalog,
    CreateOrder,
    TransitionOrder,
    GetSalesReport,
    GetChannelsReport,
    GetProductsReport,
    GetTimesReport,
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
            Self::CreateProduct => "createProduct",
            Self::ImportCatalog => "importCatalog",
            Self::PatchProduct => "patchProduct",
            Self::DeleteProduct => "deleteProduct",
            Self::CreateCategory => "createCategory",
            Self::PatchCategory => "patchCategory",
            Self::PatchVariation => "patchVariation",
            Self::PatchOption => "patchOption",
            Self::PublishCatalog => "publishCatalog",
            Self::CreateOrder => "createExternalOrder",
            Self::TransitionOrder => "transitionExternalOrder",
            Self::GetSalesReport => "getSalesReport",
            Self::GetChannelsReport => "getChannelsReport",
            Self::GetProductsReport => "getProductsReport",
            Self::GetTimesReport => "getTimesReport",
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
        method: "POST",
        path: "/api/v1/catalog/products",
        operation: ApiOperation::CreateProduct,
        summary: "Create a draft product and mark unpublished changes.",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "POST",
        path: "/api/v1/catalog/imports",
        operation: ApiOperation::ImportCatalog,
        summary: "Atomically create or update up to 200 draft products in one call (1 MiB limit, published=false). Do not put personal data in client_ref.",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "PATCH",
        path: "/api/v1/catalog/products/{id}",
        operation: ApiOperation::PatchProduct,
        summary: "Update specified fields of a draft product and mark unpublished changes.",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "DELETE",
        path: "/api/v1/catalog/products/{id}",
        operation: ApiOperation::DeleteProduct,
        summary: "Delete a draft product and mark unpublished changes (historical orders stay unchanged).",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "POST",
        path: "/api/v1/catalog/categories",
        operation: ApiOperation::CreateCategory,
        summary: "Create a draft category and mark unpublished changes.",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "PATCH",
        path: "/api/v1/catalog/categories/{id}",
        operation: ApiOperation::PatchCategory,
        summary: "Update specified fields of a draft category and mark unpublished changes.",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "PATCH",
        path: "/api/v1/catalog/variations/{id}",
        operation: ApiOperation::PatchVariation,
        summary: "Update price and availability of a draft product variation.",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "PATCH",
        path: "/api/v1/catalog/options/{id}",
        operation: ApiOperation::PatchOption,
        summary: "Update price and availability of a draft add-on option.",
        required_scope: Some(ConnectScope::CatalogWrite),
    },
    ApiRouteSpec {
        method: "POST",
        path: "/api/v1/catalog/publish",
        operation: ApiOperation::PublishCatalog,
        summary: "Publish the entire draft menu, including changes made by people in the dashboard (6/min per establishment).",
        required_scope: Some(ConnectScope::CatalogPublish),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/orders",
        operation: ApiOperation::ListOrders,
        summary: "List cursor-paginated orders without consumer personal data.",
        required_scope: Some(ConnectScope::OrdersRead),
    },
    ApiRouteSpec {
        method: "POST",
        path: "/api/v1/orders",
        operation: ApiOperation::CreateOrder,
        summary: "Create a server-priced external order without consumer personal data. Do not put personal data in label or note.",
        required_scope: Some(ConnectScope::OrdersWrite),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/orders/{id}",
        operation: ApiOperation::GetOrder,
        summary: "Read a single order and its items without consumer personal data.",
        required_scope: Some(ConnectScope::OrdersRead),
    },
    ApiRouteSpec {
        method: "POST",
        path: "/api/v1/orders/{id}/transitions",
        operation: ApiOperation::TransitionOrder,
        summary: "Advance an external order along the order state machine (accept, preparing, ready, completed, cancelled).",
        required_scope: Some(ConnectScope::OrdersWrite),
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
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/reports/sales",
        operation: ApiOperation::GetSalesReport,
        summary: "Read daily sales totals in integer centavos (requires QR Analytics).",
        required_scope: Some(ConnectScope::AnalyticsRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/reports/channels",
        operation: ApiOperation::GetChannelsReport,
        summary: "Read sales mix by channel and payment method in integer centavos (requires QR Analytics).",
        required_scope: Some(ConnectScope::AnalyticsRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/reports/products",
        operation: ApiOperation::GetProductsReport,
        summary: "Read top products by revenue in integer centavos (requires QR Analytics).",
        required_scope: Some(ConnectScope::AnalyticsRead),
    },
    ApiRouteSpec {
        method: "GET",
        path: "/api/v1/reports/times",
        operation: ApiOperation::GetTimesReport,
        summary: "Read preparation and delivery durations in integer seconds by kind and station without courier, operator or consumer data (requires QR Analytics).",
        required_scope: Some(ConnectScope::AnalyticsRead),
    },
];

/// Finds the route that Axum matched by HTTP method and path template.
pub fn route_spec(method: &str, path: &str) -> Option<&'static ApiRouteSpec> {
    let method = if method.eq_ignore_ascii_case("HEAD") {
        "GET"
    } else {
        method
    };
    API_ROUTES
        .iter()
        .find(|spec| spec.method.eq_ignore_ascii_case(method) && spec.path == path)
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
        if spec.method != "GET" {
            params.push(json!({
                "name": "Idempotency-Key",
                "in": "header",
                "required": true,
                "description": "1 to 128 visible ASCII characters. Scoped per credential for 7 days.",
                "schema": { "type": "string", "minLength": 1, "maxLength": 128 }
            }));
        }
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
        ) && spec.method == "GET"
        {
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
        if spec.path == "/api/v1/orders" && spec.method == "GET" {
            params.push(json!({
                "name": "state",
                "in": "query",
                "required": false,
                "schema": { "type": "string" }
            }));
            params.push(json!({
                "name": "from",
                "in": "query",
                "required": false,
                "description": "Inclusive start business_date (YYYY-MM-DD, at most 366 days when paired with to). Storefront orders use the establishment time zone with a 04:00 cutoff; external, table, counter and manual orders use the Sao Paulo calendar date; /api/v1/reports/* uses the establishment local calendar day.",
                "schema": { "type": "string", "format": "date" }
            }));
            params.push(json!({
                "name": "to",
                "in": "query",
                "required": false,
                "description": "Inclusive end business_date (YYYY-MM-DD, at most 366 days when paired with from).",
                "schema": { "type": "string", "format": "date" }
            }));
        }
        if spec.path == "/api/v1/payments" && spec.method == "GET" {
            params.push(json!({
                "name": "order_id",
                "in": "query",
                "required": false,
                "schema": { "type": "string" }
            }));
            params.push(json!({
                "name": "from",
                "in": "query",
                "required": false,
                "description": "Inclusive start order business_date (YYYY-MM-DD, at most 366 days when paired with to). Uses the same business_date rule as GET /api/v1/orders.",
                "schema": { "type": "string", "format": "date" }
            }));
            params.push(json!({
                "name": "to",
                "in": "query",
                "required": false,
                "description": "Inclusive end order business_date (YYYY-MM-DD, at most 366 days when paired with from).",
                "schema": { "type": "string", "format": "date" }
            }));
        }
        if spec.path.starts_with("/api/v1/reports/") && spec.method == "GET" {
            params.push(json!({
                "name": "from",
                "in": "query",
                "required": false,
                "description": "Local date, inclusive (YYYY-MM-DD). Send both from and to together, at most 366 days, without days.",
                "schema": { "type": "string", "format": "date" }
            }));
            params.push(json!({
                "name": "to",
                "in": "query",
                "required": false,
                "description": "Local date, inclusive (YYYY-MM-DD). Send both from and to together, at most 366 days, without days.",
                "schema": { "type": "string", "format": "date" }
            }));
            params.push(json!({
                "name": "days",
                "in": "query",
                "required": false,
                "description": "Trailing local days ending today. Do not combine with from/to. When days, from and to are all absent, the last 30 days are used.",
                "schema": { "type": "integer", "minimum": 1, "maximum": 366 }
            }));
            if spec.path != "/api/v1/reports/times" {
                params.push(json!({
                    "name": "source",
                    "in": "query",
                    "required": false,
                    "schema": { "type": "string", "enum": ["live", "import", "all"], "default": "live" }
                }));
            }
        }
        if !params.is_empty() {
            op.insert("parameters".into(), Value::Array(params));
        }
        if let Some(body) = openapi_schemas::request_body(spec.operation) {
            op.insert("requestBody".into(), body);
        }
        op.insert(
            "responses".into(),
            openapi_schemas::responses(spec.operation),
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
            "description": "Versioned REST API for QR Connect. Monetary values are integer centavos. No consumer personal data is exposed or accepted; do not put personal data in external order label or note fields. All non-GET requests require an Idempotency-Key header (1-128 visible ASCII characters)."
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
