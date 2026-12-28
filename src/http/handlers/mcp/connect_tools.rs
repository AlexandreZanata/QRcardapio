//! Read-only QR Connect MCP tools gated by optional consent scopes (`orders.read`, `reports.read`).
//! Never returns consumer personal data, free notes, labels, external references, or order `public_id`.

use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use super::tools::ToolFailure;
use crate::app::AppState;
use crate::application::analytics::{local_today, report_json, reports};
use crate::application::entitlements::{Denial, authorize_with_catalog};
use crate::domain::analytics::SourceFilter;
use crate::domain::analytics::period::Compare;
use crate::domain::billing::billing_now;
use crate::domain::commerce::state_machine::OrderState;
use crate::domain::connect::filters::parse_business_date_range;
use crate::domain::connect::normalize_page_limit;
use crate::domain::entitlements::{MemberRole, Operation};
use crate::domain::mcp::{ORDERS_READ, REPORTS_READ, has_scope};
use crate::error::AppError;
use crate::infrastructure::database::queries::connect_commerce_reads;
use crate::infrastructure::database::queries::mcp_oauth::Grant;

pub const LIST_ORDERS: &str = "list_orders";
pub const GET_ORDER: &str = "get_order";
pub const GET_SALES_REPORT: &str = "get_sales_report";

pub fn scope(name: &str) -> Option<&'static str> {
    match name {
        LIST_ORDERS | GET_ORDER => Some(ORDERS_READ),
        GET_SALES_REPORT => Some(REPORTS_READ),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListOrdersArgs {
    from: Option<String>,
    to: Option<String>,
    state: Option<String>,
    cursor: Option<String>,
    limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetOrderArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SalesReportArgs {
    from: Option<String>,
    to: Option<String>,
    days: Option<i64>,
}

pub fn catalog_entries(granted_scope: &str) -> Vec<Value> {
    let mut tools = Vec::new();
    let orders_auth = json!([{"type": "oauth2", "scopes": [ORDERS_READ]}]);
    let reports_auth = json!([{"type": "oauth2", "scopes": [REPORTS_READ]}]);
    let ro = json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false});

    if has_scope(granted_scope, ORDERS_READ) {
        let state_values: Vec<&str> = OrderState::ALL.iter().map(|s| s.as_str()).collect();
        tools.push(json!({
            "name": LIST_ORDERS,
            "title": "Listar pedidos (somente leitura)",
            "description": "Lista pedidos paginados do estabelecimento autorizado, com filtro opcional por período (business_date, YYYY-MM-DD) e estado. Não retorna dados pessoais do cliente, observações, etiquetas nem links de acompanhamento.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "cursor": {
                        "type": "string",
                        "description": "Informe o valor de next_cursor retornado pela página anterior para continuar a listagem."
                    },
                    "from": {
                        "type": "string",
                        "format": "date",
                        "description": "Data inicial inclusiva (business_date, YYYY-MM-DD). Pode ser enviada sozinha ou junto com to (máximo de 366 dias)."
                    },
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                    "state": {
                        "type": "string",
                        "enum": state_values,
                        "description": "Filtra pelo estado atual do pedido (valores aceitos em inglês)."
                    },
                    "to": {
                        "type": "string",
                        "format": "date",
                        "description": "Data final inclusiva (business_date, YYYY-MM-DD). Pode ser enviada sozinha ou junto com from (máximo de 366 dias)."
                    }
                }
            },
            "annotations": ro,
            "securitySchemes": orders_auth,
            "_meta": {"securitySchemes": orders_auth}
        }));
        tools.push(json!({
            "name": GET_ORDER,
            "title": "Consultar pedido (somente leitura)",
            "description": "Retorna um pedido e seus itens pelo ID, sem dados pessoais do cliente, observações, etiquetas nem link de acompanhamento.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": {
                    "id": {"type": "string"}
                }
            },
            "annotations": ro,
            "securitySchemes": orders_auth,
            "_meta": {"securitySchemes": orders_auth}
        }));
    }
    if has_scope(granted_scope, REPORTS_READ) {
        tools.push(json!({
            "name": GET_SALES_REPORT,
            "title": "Consultar relatório de vendas (somente leitura)",
            "description": "Retorna totais de vendas, canais e produtos mais vendidos em centavos inteiros (exige QR Analytics). Envie from e to juntos (até 366 dias, sem days), ou apenas days (1 a 366), ou omita os três para consultar os últimos 30 dias.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "days": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 366,
                        "description": "Quantidade de dias encerrando hoje. Não combine com from ou to."
                    },
                    "from": {
                        "type": "string",
                        "format": "date",
                        "description": "Data local inicial inclusiva (YYYY-MM-DD). Envie sempre junto com to (máximo de 366 dias), sem days."
                    },
                    "to": {
                        "type": "string",
                        "format": "date",
                        "description": "Data local final inclusiva (YYYY-MM-DD). Envie sempre junto com from (máximo de 366 dias), sem days."
                    }
                }
            },
            "annotations": ro,
            "securitySchemes": reports_auth,
            "_meta": {"securitySchemes": reports_auth}
        }));
    }
    tools
}

pub async fn execute(
    state: &AppState,
    grant: &Grant,
    name: &str,
    args: Value,
) -> Result<Value, ToolFailure> {
    let today = billing_now().date_naive();
    authorize_with_catalog(
        &state.pool,
        &state.commercial_catalog,
        state.billing.enforcement(),
        &grant.establishment_id,
        MemberRole::Owner,
        Operation::ConnectMcpRead,
        today,
    )
    .await?
    .map_err(|denial| map_module_denial(denial, "mcp.connect_required"))?;

    match name {
        LIST_ORDERS => {
            let parsed: ListOrdersArgs = parse_args(args)?;
            let limit = normalize_page_limit(parsed.limit)?;
            let cursor = parsed
                .cursor
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if cursor.is_some_and(|c| c.len() > 128) {
                return Err(AppError::Validation("connect.error.invalid_query").into());
            }
            let order_state = parsed
                .state
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|raw| {
                    raw.parse::<OrderState>()
                        .map_err(|_| AppError::Validation("connect.error.invalid_query"))
                })
                .transpose()?
                .map(OrderState::as_str);
            let range = parse_business_date_range(parsed.from.as_deref(), parsed.to.as_deref())?;
            let (items, next_cursor) = match range {
                Some(r) => {
                    let (from_b, to_b) = r.sql_bounds();
                    connect_commerce_reads::orders_page_in_range(
                        &state.pool,
                        &grant.establishment_id,
                        &from_b,
                        &to_b,
                        order_state,
                        cursor,
                        limit,
                    )
                    .await?
                }
                None => {
                    connect_commerce_reads::orders_page(
                        &state.pool,
                        &grant.establishment_id,
                        order_state,
                        cursor,
                        limit,
                    )
                    .await?
                }
            };
            Ok(json!({ "items": items, "next_cursor": next_cursor }))
        }
        GET_ORDER => {
            let parsed: GetOrderArgs = parse_args(args)?;
            let id = parsed.id.trim();
            if id.is_empty() || id.len() > 128 {
                return Err(AppError::NotFound("error.not_found").into());
            }
            let detail =
                connect_commerce_reads::order_detail(&state.pool, &grant.establishment_id, id)
                    .await?
                    .ok_or(AppError::NotFound("error.not_found"))?;
            serde_json::to_value(detail)
                .map_err(|e| AppError::Internal(format!("serialize order detail: {e}")).into())
        }
        GET_SALES_REPORT => {
            authorize_with_catalog(
                &state.pool,
                &state.commercial_catalog,
                state.billing.enforcement(),
                &grant.establishment_id,
                MemberRole::Owner,
                Operation::AnalyticsReportAdvanced,
                today,
            )
            .await?
            .map_err(|denial| map_module_denial(denial, "mcp.analytics_required"))?;
            let parsed: SalesReportArgs = parse_args(args)?;
            let local_day = local_today(&state.pool, &grant.establishment_id, Utc::now()).await?;
            let period = report_json::parse_period(
                parsed.from.as_deref(),
                parsed.to.as_deref(),
                parsed.days,
                local_day,
                "connect.error.invalid_query",
            )
            .map_err(|error| ToolFailure {
                error,
                hint: Some(
                    "Envie from e to juntos (YYYY-MM-DD, até 366 dias) sem days, apenas days (1 a 366), ou omita os três para os últimos 30 dias."
                        .to_owned(),
                ),
                extra: None,
            })?;
            let report = reports::load(
                &state.pool,
                &grant.establishment_id,
                period,
                Compare::None,
                SourceFilter::Live,
            )
            .await?;
            Ok(report_json::mcp_sales_summary_json(period, &report))
        }
        _ => Err(AppError::NotFound("error.not_found").into()),
    }
}

fn map_module_denial(denial: Denial, not_entitled_key: &'static str) -> AppError {
    match denial {
        Denial::NotEntitled(_) => AppError::Forbidden(not_entitled_key),
        other => other.into_error(),
    }
}

fn parse_args<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, ToolFailure> {
    serde_json::from_value(args).map_err(|_| ToolFailure {
        error: AppError::Validation("connect.error.invalid_query"),
        hint: None,
        extra: None,
    })
}
