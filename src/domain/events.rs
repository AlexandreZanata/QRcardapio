//! Domain events written to the transactional outbox (`domain_events`).
//! `contracts/events/registry.json` documents every event; tests enforce parity.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    SubscriptionActivated,
    SubscriptionChanged,
    SubscriptionExpired,
    EntitlementGranted,
    EntitlementRevoked,
    EstablishmentSuspended,
    EstablishmentReinstated,
    CatalogPublished,
    OrderCreated,
    OrderAccepted,
    OrderRejected,
    OrderPreparing,
    OrderReady,
    OrderCompleted,
    OrderCancelled,
    PaymentConfirmed,
    PaymentRefunded,
    TableSessionOpened,
    TableBillClosed,
    KitchenTicketCreated,
    KitchenTicketStarted,
    KitchenTicketReady,
    DeliveryCreated,
    DeliveryAssigned,
    DeliveryCompleted,
    DeliveryFailed,
    LoyaltyPointsGranted,
    LoyaltyPointsReversed,
    LoyaltyPointsRedeemed,
    LoyaltyPointsDebited,
    LoyaltyPointsExpired,
    PosSaleRegistered,
    CashRegisterOpened,
    CashRegisterClosed,
    CustomDomainChanged,
    MemberRoleChanged,
}

impl EventType {
    pub const ALL: [Self; 36] = [
        Self::SubscriptionActivated,
        Self::SubscriptionChanged,
        Self::SubscriptionExpired,
        Self::EntitlementGranted,
        Self::EntitlementRevoked,
        Self::EstablishmentSuspended,
        Self::EstablishmentReinstated,
        Self::CatalogPublished,
        Self::OrderCreated,
        Self::OrderAccepted,
        Self::OrderRejected,
        Self::OrderPreparing,
        Self::OrderReady,
        Self::OrderCompleted,
        Self::OrderCancelled,
        Self::PaymentConfirmed,
        Self::PaymentRefunded,
        Self::TableSessionOpened,
        Self::TableBillClosed,
        Self::KitchenTicketCreated,
        Self::KitchenTicketStarted,
        Self::KitchenTicketReady,
        Self::DeliveryCreated,
        Self::DeliveryAssigned,
        Self::DeliveryCompleted,
        Self::DeliveryFailed,
        Self::LoyaltyPointsGranted,
        Self::LoyaltyPointsReversed,
        Self::LoyaltyPointsRedeemed,
        Self::LoyaltyPointsDebited,
        Self::LoyaltyPointsExpired,
        Self::PosSaleRegistered,
        Self::CashRegisterOpened,
        Self::CashRegisterClosed,
        Self::CustomDomainChanged,
        Self::MemberRoleChanged,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SubscriptionActivated => "SubscriptionActivated",
            Self::SubscriptionChanged => "SubscriptionChanged",
            Self::SubscriptionExpired => "SubscriptionExpired",
            Self::EntitlementGranted => "EntitlementGranted",
            Self::EntitlementRevoked => "EntitlementRevoked",
            Self::EstablishmentSuspended => "EstablishmentSuspended",
            Self::EstablishmentReinstated => "EstablishmentReinstated",
            Self::CatalogPublished => "CatalogPublished",
            Self::OrderCreated => "OrderCreated",
            Self::OrderAccepted => "OrderAccepted",
            Self::OrderRejected => "OrderRejected",
            Self::OrderPreparing => "OrderPreparing",
            Self::OrderReady => "OrderReady",
            Self::OrderCompleted => "OrderCompleted",
            Self::OrderCancelled => "OrderCancelled",
            Self::PaymentConfirmed => "PaymentConfirmed",
            Self::PaymentRefunded => "PaymentRefunded",
            Self::TableSessionOpened => "TableSessionOpened",
            Self::TableBillClosed => "TableBillClosed",
            Self::KitchenTicketCreated => "KitchenTicketCreated",
            Self::KitchenTicketStarted => "KitchenTicketStarted",
            Self::KitchenTicketReady => "KitchenTicketReady",
            Self::DeliveryCreated => "DeliveryCreated",
            Self::DeliveryAssigned => "DeliveryAssigned",
            Self::DeliveryCompleted => "DeliveryCompleted",
            Self::DeliveryFailed => "DeliveryFailed",
            Self::LoyaltyPointsGranted => "LoyaltyPointsGranted",
            Self::LoyaltyPointsReversed => "LoyaltyPointsReversed",
            Self::LoyaltyPointsRedeemed => "LoyaltyPointsRedeemed",
            Self::LoyaltyPointsDebited => "LoyaltyPointsDebited",
            Self::LoyaltyPointsExpired => "LoyaltyPointsExpired",
            Self::PosSaleRegistered => "PosSaleRegistered",
            Self::CashRegisterOpened => "CashRegisterOpened",
            Self::CashRegisterClosed => "CashRegisterClosed",
            Self::CustomDomainChanged => "CustomDomainChanged",
            Self::MemberRoleChanged => "MemberRoleChanged",
        }
    }

    pub const fn version(self) -> u32 {
        1
    }

    pub const fn aggregate_type(self) -> &'static str {
        match self {
            Self::SubscriptionActivated | Self::SubscriptionChanged | Self::SubscriptionExpired => {
                "commercial_contract"
            }
            Self::EntitlementGranted | Self::EntitlementRevoked => "entitlement_grant",
            Self::EstablishmentSuspended
            | Self::EstablishmentReinstated
            | Self::CatalogPublished => "establishment",
            Self::OrderCreated
            | Self::OrderAccepted
            | Self::OrderRejected
            | Self::OrderPreparing
            | Self::OrderReady
            | Self::OrderCompleted
            | Self::OrderCancelled
            | Self::PosSaleRegistered => "order",
            Self::CashRegisterOpened | Self::CashRegisterClosed => "cash_session",
            Self::PaymentConfirmed | Self::PaymentRefunded => "order_payment",
            Self::TableSessionOpened | Self::TableBillClosed => "table_session",
            Self::KitchenTicketCreated | Self::KitchenTicketStarted | Self::KitchenTicketReady => {
                "kitchen_ticket"
            }
            Self::DeliveryCreated
            | Self::DeliveryAssigned
            | Self::DeliveryCompleted
            | Self::DeliveryFailed => "delivery",
            Self::LoyaltyPointsGranted
            | Self::LoyaltyPointsReversed
            | Self::LoyaltyPointsRedeemed
            | Self::LoyaltyPointsDebited
            | Self::LoyaltyPointsExpired => "loyalty_wallet",
            Self::CustomDomainChanged => "custom_domain",
            Self::MemberRoleChanged => "member",
        }
    }
}

/// An event ready to be appended in the same transaction as its state change.
/// Payloads must only carry identifiers and integer amounts, never personal data.
#[derive(Debug, Clone)]
pub struct NewEvent {
    pub event_type: EventType,
    pub establishment_id: String,
    pub aggregate_id: String,
    pub correlation_id: Option<String>,
    pub causation_id: Option<String>,
    pub payload: Value,
    pub dedupe_key: Option<String>,
}

impl NewEvent {
    pub fn new(
        event_type: EventType,
        establishment_id: &str,
        aggregate_id: &str,
        payload: Value,
    ) -> Self {
        Self {
            event_type,
            establishment_id: establishment_id.to_owned(),
            aggregate_id: aggregate_id.to_owned(),
            correlation_id: None,
            causation_id: None,
            payload,
            dedupe_key: None,
        }
    }

    pub fn deduplicated(mut self, key: String) -> Self {
        self.dedupe_key = Some(key);
        self
    }

    pub fn correlated(mut self, correlation_id: Option<String>) -> Self {
        self.correlation_id = correlation_id;
        self
    }
}
