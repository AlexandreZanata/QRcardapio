//! OpenAPI 3.1 request bodies and response schemas for QR Connect write routes.

use serde_json::{Value, json};

use super::openapi::ApiOperation;

pub(super) fn request_body(operation: ApiOperation) -> Option<Value> {
    let schema = match operation {
        ApiOperation::ImportCatalog => json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["items"],
            "properties": {
                "items": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 200,
                    "items": {
                        "oneOf": [
                            {
                                "type": "object",
                                "description": "Create a new draft product (omit id).",
                                "additionalProperties": false,
                                "required": ["category_id", "name", "price_centavos"],
                                "not": { "required": ["id"] },
                                "properties": {
                                    "client_ref": { "type": "string", "minLength": 1, "maxLength": 64, "description": "Optional caller reference echoed in the result. Do not include consumer personal data." },
                                    "category_id": { "type": "string" },
                                    "name": { "type": "string", "minLength": 1, "maxLength": 100 },
                                    "name_en": { "type": "string", "maxLength": 100 },
                                    "name_es": { "type": "string", "maxLength": 100 },
                                    "description": { "type": "string", "maxLength": 320 },
                                    "description_en": { "type": "string", "maxLength": 320 },
                                    "description_es": { "type": "string", "maxLength": 320 },
                                    "price_centavos": { "type": "integer", "minimum": 0, "maximum": 99999999 },
                                    "available": { "type": "boolean" },
                                    "visible": { "type": "boolean" }
                                }
                            },
                            {
                                "type": "object",
                                "description": "Update an existing draft product (visible is refused). Provide id plus at least one updatable field; client_ref alone does not count as a change.",
                                "additionalProperties": false,
                                "required": ["id"],
                                "minProperties": 2,
                                "properties": {
                                    "client_ref": { "type": "string", "minLength": 1, "maxLength": 64, "description": "Optional caller reference echoed in the result. Does not count as an updated field. Do not include consumer personal data." },
                                    "id": { "type": "string" },
                                    "category_id": { "type": "string" },
                                    "name": { "type": "string", "minLength": 1, "maxLength": 100 },
                                    "name_en": { "type": "string", "maxLength": 100 },
                                    "name_es": { "type": "string", "maxLength": 100 },
                                    "description": { "type": "string", "maxLength": 320 },
                                    "description_en": { "type": "string", "maxLength": 320 },
                                    "description_es": { "type": "string", "maxLength": 320 },
                                    "price_centavos": { "type": "integer", "minimum": 0, "maximum": 99999999 },
                                    "available": { "type": "boolean" }
                                }
                            }
                        ]
                    }
                }
            }
        }),
        ApiOperation::CreateProduct => json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["category_id", "name", "price_centavos"],
            "properties": {
                "category_id": { "type": "string" },
                "name": { "type": "string", "minLength": 1, "maxLength": 100 },
                "name_en": { "type": "string", "maxLength": 100 },
                "name_es": { "type": "string", "maxLength": 100 },
                "description": { "type": "string", "maxLength": 320 },
                "description_en": { "type": "string", "maxLength": 320 },
                "description_es": { "type": "string", "maxLength": 320 },
                "price_centavos": { "type": "integer", "minimum": 0, "maximum": 99999999 },
                "available": { "type": "boolean" },
                "visible": { "type": "boolean" }
            }
        }),
        ApiOperation::PatchProduct => json!({
            "type": "object",
            "additionalProperties": false,
            "minProperties": 1,
            "properties": {
                "category_id": { "type": "string" },
                "name": { "type": "string", "minLength": 1, "maxLength": 100 },
                "name_en": { "type": "string", "maxLength": 100 },
                "name_es": { "type": "string", "maxLength": 100 },
                "description": { "type": "string", "maxLength": 320 },
                "description_en": { "type": "string", "maxLength": 320 },
                "description_es": { "type": "string", "maxLength": 320 },
                "price_centavos": { "type": "integer", "minimum": 0, "maximum": 99999999 },
                "available": { "type": "boolean" }
            }
        }),
        ApiOperation::CreateCategory => json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["name"],
            "properties": {
                "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                "name_en": { "type": "string", "maxLength": 80 },
                "name_es": { "type": "string", "maxLength": 80 },
                "description": { "type": "string", "maxLength": 240 },
                "description_en": { "type": "string", "maxLength": 240 },
                "description_es": { "type": "string", "maxLength": 240 },
                "visible": { "type": "boolean" }
            }
        }),
        ApiOperation::PatchCategory => json!({
            "type": "object",
            "additionalProperties": false,
            "minProperties": 1,
            "properties": {
                "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                "name_en": { "type": "string", "maxLength": 80 },
                "name_es": { "type": "string", "maxLength": 80 },
                "description": { "type": "string", "maxLength": 240 },
                "description_en": { "type": "string", "maxLength": 240 },
                "description_es": { "type": "string", "maxLength": 240 },
                "visible": { "type": "boolean" }
            }
        }),
        ApiOperation::PatchVariation | ApiOperation::PatchOption => json!({
            "type": "object",
            "additionalProperties": false,
            "minProperties": 1,
            "properties": {
                "price_centavos": { "type": "integer", "minimum": 0, "maximum": 1000000 },
                "available": { "type": "boolean" }
            }
        }),
        ApiOperation::CreateOrder => json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["external_reference", "fulfillment", "lines", "payment", "expected_total_centavos"],
            "properties": {
                "external_reference": { "type": "string", "minLength": 1, "maxLength": 64 },
                "fulfillment": { "type": "string", "enum": ["pickup", "delivery"] },
                "lines": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 50,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["product_id", "quantity"],
                        "properties": {
                            "product_id": { "type": "string" },
                            "variation_id": { "type": ["string", "null"] },
                            "quantity": { "type": "integer", "minimum": 1, "maximum": 99 },
                            "options": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "additionalProperties": false,
                                    "required": ["option_id", "quantity"],
                                    "properties": {
                                        "option_id": { "type": "string" },
                                        "quantity": { "type": "integer", "minimum": 1, "maximum": 99 }
                                    }
                                }
                            },
                            "note": { "type": "string", "maxLength": 140, "description": "Optional line note. Do not include consumer personal data." },
                            "half": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["product_id"],
                                "description": "Optional second half when both products allow half-and-half in the same category and size.",
                                "properties": {
                                    "product_id": { "type": "string" },
                                    "variation_id": { "type": ["string", "null"] }
                                }
                            }
                        }
                    }
                },
                "payment": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["method"],
                    "properties": {
                        "method": { "type": "string", "enum": ["cash", "card_on_delivery", "pix_on_delivery"] },
                        "change_for_centavos": { "type": ["integer", "null"], "minimum": 0 }
                    }
                },
                "label": { "type": "string", "maxLength": 40, "description": "Short display label. Do not include consumer personal data." },
                "note": { "type": "string", "maxLength": 280, "description": "Operational note. Do not include consumer personal data." },
                "expected_total_centavos": { "type": "integer", "minimum": 0, "maximum": 1000000 }
            }
        }),
        ApiOperation::TransitionOrder => json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["to", "expected_version"],
            "properties": {
                "to": { "type": "string", "enum": ["accepted", "preparing", "ready", "completed", "cancelled"] },
                "expected_version": { "type": "integer", "minimum": 1 },
                "reason_code": {
                    "type": "string",
                    "enum": ["consumer_request", "item_unavailable", "delivery_failed", "payment_issue", "other"]
                }
            }
        }),
        ApiOperation::PublishCatalog => {
            return Some(json!({
                "required": false,
                "content": {
                    "application/json": {
                        "schema": { "type": "object", "additionalProperties": false }
                    }
                }
            }));
        }
        _ => return None,
    };
    Some(json!({
        "required": true,
        "content": {
            "application/json": {
                "schema": schema
            }
        }
    }))
}

pub(super) fn responses(operation: ApiOperation) -> Value {
    let replayed = json!({
        "Idempotency-Replayed": {
            "description": "Present and set to true when the response was replayed from a previous call with the same Idempotency-Key.",
            "schema": { "type": "string", "enum": ["true"] }
        }
    });
    match operation {
        ApiOperation::ImportCatalog => json!({
            "200": { "description": "All items applied to draft: { published: false, created, updated, items: [{ line, client_ref, id, action }] }", "headers": replayed },
            "400": { "description": "Missing/invalid Idempotency-Key, malformed JSON, duplicate key, or invalid outer shape" },
            "401": { "description": "Missing, invalid, revoked, or expired credential" },
            "403": { "description": "Lifecycle unavailable, suspended, not entitled, or missing scope" },
            "413": { "description": "Request body exceeds 1 MiB" },
            "415": { "description": "Unsupported Media Type (expected application/json)" },
            "422": { "description": "Per-line validation errors (errors: [{line, client_ref, code}]), menu row limit exceeded on create, or Idempotency-Key reused with a different request", "headers": replayed },
            "429": { "description": "Rate limit exceeded (includes Retry-After header)" }
        }),
        ApiOperation::CreateProduct | ApiOperation::CreateCategory => json!({
            "201": { "description": "Created draft resource with published=false", "headers": replayed },
            "400": { "description": "Missing/invalid Idempotency-Key, malformed JSON, null in non-null field, or unknown field" },
            "401": { "description": "Missing, invalid, revoked, or expired credential" },
            "403": { "description": "Lifecycle unavailable, suspended, not entitled, or missing scope" },
            "404": { "description": "Referenced category not found in this establishment" },
            "413": { "description": "Request body exceeds 64 KiB" },
            "415": { "description": "Unsupported Media Type (expected application/json)" },
            "422": { "description": "Business validation error or Idempotency-Key reused with a different request", "headers": replayed },
            "429": { "description": "Rate limit exceeded (includes Retry-After header)" }
        }),
        ApiOperation::CreateOrder => json!({
            "201": { "description": "External order created", "headers": replayed },
            "400": { "description": "Missing/invalid Idempotency-Key, malformed JSON, null in non-null field, or unknown field" },
            "401": { "description": "Missing, invalid, revoked, or expired credential" },
            "403": { "description": "Lifecycle unavailable, suspended, not entitled, or missing scope" },
            "409": { "description": "Catalog repriced/unavailable (commerce.checkout_repriced) or duplicate external_reference (includes existing_order_id)", "headers": replayed },
            "413": { "description": "Request body exceeds 64 KiB" },
            "415": { "description": "Unsupported Media Type (expected application/json)" },
            "422": { "description": "Business validation error or Idempotency-Key reused with a different request", "headers": replayed },
            "429": { "description": "Rate limit exceeded (includes Retry-After header)" }
        }),
        ApiOperation::PublishCatalog => json!({
            "200": { "description": "Entire draft menu published (including dashboard changes). Note: file writes cannot share a SQLite transaction with the idempotency record; repeating a publish is harmless.", "headers": replayed },
            "400": { "description": "Missing/invalid Idempotency-Key, malformed JSON, or unknown field" },
            "401": { "description": "Missing, invalid, revoked, or expired credential" },
            "403": { "description": "Lifecycle unavailable, suspended, not entitled (connect.api.use or menu.publish), or missing scope" },
            "413": { "description": "Request body exceeds 64 KiB" },
            "415": { "description": "Unsupported Media Type (expected application/json when body or Content-Type is sent)" },
            "422": { "description": "Idempotency-Key reused with a different request" },
            "429": { "description": "Rate limit exceeded (60/min credential, 120/min establishment, or 6/min publish per establishment)" }
        }),
        ApiOperation::PatchProduct
        | ApiOperation::DeleteProduct
        | ApiOperation::PatchCategory
        | ApiOperation::PatchVariation
        | ApiOperation::PatchOption
        | ApiOperation::TransitionOrder => json!({
            "200": { "description": "Updated resource or transition result", "headers": replayed },
            "400": { "description": "Missing/invalid Idempotency-Key, malformed JSON, null in non-null field, or unknown field" },
            "401": { "description": "Missing, invalid, revoked, or expired credential" },
            "403": { "description": "Lifecycle unavailable, suspended, not entitled, or missing scope" },
            "404": { "description": "Resource not found in this establishment (or non-external order for transitions)" },
            "409": { "description": "State or version conflict", "headers": replayed },
            "413": { "description": "Request body exceeds 64 KiB" },
            "415": { "description": "Unsupported Media Type (expected application/json)" },
            "422": { "description": "Business validation error or Idempotency-Key reused with a different request", "headers": replayed },
            "429": { "description": "Rate limit exceeded (includes Retry-After header)" }
        }),
        _ => json!({
            "200": { "description": "OK" },
            "401": { "description": "Missing, invalid, revoked, or expired credential" },
            "403": { "description": "Lifecycle unavailable, suspended, not entitled, or missing scope" },
            "404": { "description": "Resource not found in this establishment" },
            "422": { "description": "Invalid query parameter" },
            "429": { "description": "Rate limit exceeded (includes Retry-After header)" }
        }),
    }
}
