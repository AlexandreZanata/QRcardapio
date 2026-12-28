use super::Capability;

/// Role of a staff member inside one establishment (`establishment_members` or `establishment_member_roles`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberRole {
    Owner,
    Manager,
    Cashier,
    Waiter,
    KitchenOperator,
    Courier,
}

impl MemberRole {
    pub const ALL: [Self; 6] = [
        Self::Owner,
        Self::Manager,
        Self::Cashier,
        Self::Waiter,
        Self::KitchenOperator,
        Self::Courier,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Manager => "manager",
            Self::Cashier => "cashier",
            Self::Waiter => "waiter",
            Self::KitchenOperator => "kitchen_operator",
            Self::Courier => "courier",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == raw)
    }
}

/// Effective authorization role for an operation (establishment staff or storefront consumer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorRole {
    Member(MemberRole),
    Consumer,
    IntegrationCredential,
}

impl ActorRole {
    pub const ALL: [Self; 8] = [
        Self::Member(MemberRole::Owner),
        Self::Member(MemberRole::Manager),
        Self::Member(MemberRole::Cashier),
        Self::Member(MemberRole::Waiter),
        Self::Member(MemberRole::KitchenOperator),
        Self::Member(MemberRole::Courier),
        Self::Consumer,
        Self::IntegrationCredential,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Member(role) => role.as_str(),
            Self::Consumer => "consumer",
            Self::IntegrationCredential => "integration_credential",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == raw)
    }
}

impl From<MemberRole> for ActorRole {
    fn from(role: MemberRole) -> Self {
        Self::Member(role)
    }
}

/// How an operation behaves once the capability that protects it is no longer active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterExpiry {
    /// Creates new protected commercial activity.
    Deny,
    /// Free QR Core operation or reversal of existing work.
    Allow,
    /// Allowed only for work already started while the capability was active.
    CompleteExisting,
}

impl AfterExpiry {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Allow => "allow",
            Self::CompleteExisting => "complete_existing",
        }
    }
}

/// Implemented operations guarded by `application::entitlements::authorize`.
/// Planned operations live only in `contracts/entitlements/authorization-rules.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    PublishMenu,
    UnpublishMenu,
    EditMenuDraft,
    ViewBilling,
    ManageBilling,
    ManageBusinessHours,
    ManageCustomers,
    ExportData,
    EraseCustomer,
    DeliveryStorefrontPublish,
    DeliveryStorefrontUnpublish,
    DeliveryOrderPlace,
    DeliveryOrderProgress,
    DeliveryOrderRefund,
    DeliverySettingsUpdate,
    DeliveryOrderCancel,
    DeliveryOrderRate,
    DeliveryRatingModerate,
    TablesSessionOpen,
    TablesOrderPlace,
    TablesWaiterCall,
    TablesItemTransfer,
    TablesBillClose,
    TablesOrderProgress,
    TablesSessionManage,
    TablesSettingsManage,
    KitchenTicketProgress,
    KitchenTicketCreate,
    KitchenStationConfigure,
    KitchenProductAvailability,
    FleetDeliveryRegister,
    FleetDeliveryAssign,
    FleetDeliveryComplete,
    FleetCourierManage,
    FleetOfferAccept,
    LoyaltyPointsCredit,
    LoyaltyPointsReverse,
    LoyaltyPointsDebit,
    LoyaltyRewardConfigure,
    LoyaltyRewardRedeem,
    AnalyticsReportAdvanced,
    AnalyticsReportRead,
    AnalyticsImportRun,
    ConfigureCustomDomain,
    PosSaleRegister,
    PosCashRegisterOpen,
    PosCashMovementRegister,
    PosCashRegisterClose,
    PosSaleCancel,
    PosSaleRefund,
    PosDiscountApprove,
    PosStockAdjust,
    PosCashSessionReopen,
    ConnectApiCall,
    ConnectCatalogWrite,
    ConnectOrderPlace,
    ConnectOrderProgress,
    ConnectOrderRefund,
    ConnectIntegrationsView,
    ConnectCredentialIssue,
    ConnectCredentialRevoke,
    ConnectWebhookConfigure,
    ConnectWebhookDisable,
    ConnectAutomationManage,
    ConnectAutomationDisable,
    ConnectMcpRead,
    MembersView,
    MembersManage,
    ViewAudit,
}

const OWNER_ONLY: &[ActorRole] = &[ActorRole::Member(MemberRole::Owner)];
const OWNER_AND_MANAGER: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
];
const DELIVERY_STAFF: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::Cashier),
    ActorRole::Member(MemberRole::Waiter),
];
const TABLES_SESSION_STAFF: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::Waiter),
];
const TABLES_ORDER_ACTORS: &[ActorRole] = &[
    ActorRole::Consumer,
    ActorRole::Member(MemberRole::Waiter),
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
];
const CONSUMER_ONLY: &[ActorRole] = &[ActorRole::Consumer];
const INTEGRATION_CREDENTIAL_ONLY: &[ActorRole] = &[ActorRole::IntegrationCredential];
const KITCHEN_PROGRESS_ACTORS: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::KitchenOperator),
    ActorRole::Member(MemberRole::Waiter),
    ActorRole::Member(MemberRole::Courier),
];
const KITCHEN_AVAILABILITY_ACTORS: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::KitchenOperator),
];
const FLEET_COMPLETE_ACTORS: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::Courier),
];
const COURIER_ONLY: &[ActorRole] = &[ActorRole::Member(MemberRole::Courier)];
const LOYALTY_COUNTER_ACTORS: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::Cashier),
];
const LOYALTY_REDEEM_ACTORS: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::Cashier),
    ActorRole::Consumer,
];
const POS_COUNTER_ACTORS: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::Cashier),
];
const KITCHEN_CREATE_ACTORS: &[ActorRole] = &[
    ActorRole::Member(MemberRole::Owner),
    ActorRole::Member(MemberRole::Manager),
    ActorRole::Member(MemberRole::KitchenOperator),
    ActorRole::Member(MemberRole::Waiter),
    ActorRole::Member(MemberRole::Cashier),
];

impl Operation {
    pub const ALL: [Self; 69] = [
        Self::PublishMenu,
        Self::UnpublishMenu,
        Self::EditMenuDraft,
        Self::ViewBilling,
        Self::ManageBilling,
        Self::ManageBusinessHours,
        Self::ManageCustomers,
        Self::ExportData,
        Self::EraseCustomer,
        Self::DeliveryStorefrontPublish,
        Self::DeliveryStorefrontUnpublish,
        Self::DeliveryOrderPlace,
        Self::DeliveryOrderProgress,
        Self::DeliveryOrderRefund,
        Self::DeliverySettingsUpdate,
        Self::DeliveryOrderCancel,
        Self::DeliveryOrderRate,
        Self::DeliveryRatingModerate,
        Self::TablesSessionOpen,
        Self::TablesOrderPlace,
        Self::TablesWaiterCall,
        Self::TablesItemTransfer,
        Self::TablesBillClose,
        Self::TablesOrderProgress,
        Self::TablesSessionManage,
        Self::TablesSettingsManage,
        Self::KitchenTicketProgress,
        Self::KitchenTicketCreate,
        Self::KitchenStationConfigure,
        Self::KitchenProductAvailability,
        Self::FleetDeliveryRegister,
        Self::FleetDeliveryAssign,
        Self::FleetDeliveryComplete,
        Self::FleetCourierManage,
        Self::FleetOfferAccept,
        Self::LoyaltyPointsCredit,
        Self::LoyaltyPointsReverse,
        Self::LoyaltyPointsDebit,
        Self::LoyaltyRewardConfigure,
        Self::LoyaltyRewardRedeem,
        Self::AnalyticsReportAdvanced,
        Self::AnalyticsReportRead,
        Self::AnalyticsImportRun,
        Self::ConfigureCustomDomain,
        Self::PosSaleRegister,
        Self::PosCashRegisterOpen,
        Self::PosCashMovementRegister,
        Self::PosCashRegisterClose,
        Self::PosSaleCancel,
        Self::PosSaleRefund,
        Self::PosDiscountApprove,
        Self::PosStockAdjust,
        Self::PosCashSessionReopen,
        Self::ConnectApiCall,
        Self::ConnectCatalogWrite,
        Self::ConnectOrderPlace,
        Self::ConnectOrderProgress,
        Self::ConnectOrderRefund,
        Self::ConnectIntegrationsView,
        Self::ConnectCredentialIssue,
        Self::ConnectCredentialRevoke,
        Self::ConnectWebhookConfigure,
        Self::ConnectWebhookDisable,
        Self::ConnectAutomationManage,
        Self::ConnectAutomationDisable,
        Self::ConnectMcpRead,
        Self::MembersView,
        Self::MembersManage,
        Self::ViewAudit,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PublishMenu => "menu.publish",
            Self::UnpublishMenu => "menu.unpublish",
            Self::EditMenuDraft => "menu.draft.edit",
            Self::ViewBilling => "billing.view",
            Self::ManageBilling => "billing.manage",
            Self::ManageBusinessHours => "commerce.hours.manage",
            Self::ManageCustomers => "customers.manage",
            Self::ExportData => "data.export",
            Self::EraseCustomer => "data.customer.erase",
            Self::DeliveryStorefrontPublish => "delivery.storefront.publish",
            Self::DeliveryStorefrontUnpublish => "delivery.storefront.unpublish",
            Self::DeliveryOrderPlace => "delivery.order.place",
            Self::DeliveryOrderProgress => "delivery.order.progress",
            Self::DeliveryOrderRefund => "delivery.order.refund",
            Self::DeliverySettingsUpdate => "delivery.settings.update",
            Self::DeliveryOrderCancel => "delivery.order.cancel",
            Self::DeliveryOrderRate => "delivery.order.rate",
            Self::DeliveryRatingModerate => "delivery.rating.moderate",
            Self::TablesSessionOpen => "tables.session.open",
            Self::TablesOrderPlace => "tables.order.place",
            Self::TablesWaiterCall => "tables.waiter.call",
            Self::TablesItemTransfer => "tables.item.transfer",
            Self::TablesBillClose => "tables.bill.close",
            Self::TablesOrderProgress => "tables.order.progress",
            Self::TablesSessionManage => "tables.session.manage",
            Self::TablesSettingsManage => "tables.settings.manage",
            Self::KitchenTicketProgress => "kitchen.ticket.progress",
            Self::KitchenTicketCreate => "kitchen.ticket.create",
            Self::KitchenStationConfigure => "kitchen.station.configure",
            Self::KitchenProductAvailability => "kitchen.product.availability",
            Self::FleetDeliveryRegister => "fleet.delivery.register",
            Self::FleetDeliveryAssign => "fleet.delivery.assign",
            Self::FleetDeliveryComplete => "fleet.delivery.complete",
            Self::FleetCourierManage => "fleet.courier.manage",
            Self::FleetOfferAccept => "fleet.offer.accept",
            Self::LoyaltyPointsCredit => "loyalty.points.credit",
            Self::LoyaltyPointsReverse => "loyalty.points.reverse",
            Self::LoyaltyPointsDebit => "loyalty.points.debit",
            Self::LoyaltyRewardConfigure => "loyalty.reward.configure",
            Self::LoyaltyRewardRedeem => "loyalty.reward.redeem",
            Self::AnalyticsReportAdvanced => "analytics.report.advanced",
            Self::AnalyticsReportRead => "analytics.report.read",
            Self::AnalyticsImportRun => "analytics.import.run",
            Self::ConfigureCustomDomain => "branding.custom_domain.configure",
            Self::PosSaleRegister => "pos.sale.register",
            Self::PosCashRegisterOpen => "pos.cash_register.open",
            Self::PosCashMovementRegister => "pos.cash_movement.register",
            Self::PosCashRegisterClose => "pos.cash_register.close",
            Self::PosSaleCancel => "pos.sale.cancel",
            Self::PosSaleRefund => "pos.sale.refund",
            Self::PosDiscountApprove => "pos.discount.approve",
            Self::PosStockAdjust => "pos.stock.adjust",
            Self::PosCashSessionReopen => "pos.cash_session.reopen",
            Self::ConnectApiCall => "connect.api.call",
            Self::ConnectCatalogWrite => "connect.catalog.write",
            Self::ConnectOrderPlace => "connect.order.place",
            Self::ConnectOrderProgress => "connect.order.progress",
            Self::ConnectOrderRefund => "connect.order.refund",
            Self::ConnectIntegrationsView => "connect.integrations.view",
            Self::ConnectCredentialIssue => "connect.credential.issue",
            Self::ConnectCredentialRevoke => "connect.credential.revoke",
            Self::ConnectWebhookConfigure => "connect.webhook.configure",
            Self::ConnectWebhookDisable => "connect.webhook.disable",
            Self::ConnectAutomationManage => "connect.automation.manage",
            Self::ConnectAutomationDisable => "connect.automation.disable",
            Self::ConnectMcpRead => "connect.mcp.read",
            Self::MembersView => "members.view",
            Self::MembersManage => "members.manage",
            Self::ViewAudit => "audit.view",
        }
    }

    pub const fn roles(self) -> &'static [ActorRole] {
        match self {
            Self::ManageBilling
            | Self::ExportData
            | Self::EraseCustomer
            | Self::ConfigureCustomDomain
            | Self::ConnectCredentialIssue
            | Self::ConnectCredentialRevoke
            | Self::ConnectWebhookConfigure
            | Self::ConnectWebhookDisable
            | Self::ConnectAutomationManage
            | Self::ConnectAutomationDisable
            | Self::ConnectMcpRead
            | Self::ViewAudit => OWNER_ONLY,
            Self::PublishMenu
            | Self::UnpublishMenu
            | Self::EditMenuDraft
            | Self::ViewBilling
            | Self::ManageBusinessHours
            | Self::ManageCustomers
            | Self::DeliveryStorefrontPublish
            | Self::DeliveryStorefrontUnpublish
            | Self::DeliveryOrderRefund
            | Self::DeliveryRatingModerate
            | Self::ConnectOrderRefund
            | Self::DeliverySettingsUpdate
            | Self::TablesSettingsManage
            | Self::KitchenStationConfigure
            | Self::FleetDeliveryRegister
            | Self::FleetDeliveryAssign
            | Self::FleetCourierManage
            | Self::LoyaltyPointsReverse
            | Self::LoyaltyRewardConfigure
            | Self::ConnectIntegrationsView
            | Self::AnalyticsReportAdvanced
            | Self::AnalyticsImportRun
            | Self::PosSaleCancel
            | Self::PosSaleRefund
            | Self::PosDiscountApprove
            | Self::PosStockAdjust
            | Self::PosCashSessionReopen
            | Self::MembersView
            | Self::MembersManage => OWNER_AND_MANAGER,
            Self::PosSaleRegister
            | Self::PosCashRegisterOpen
            | Self::PosCashMovementRegister
            | Self::PosCashRegisterClose => POS_COUNTER_ACTORS,
            Self::ConnectApiCall
            | Self::ConnectCatalogWrite
            | Self::ConnectOrderPlace
            | Self::AnalyticsReportRead => INTEGRATION_CREDENTIAL_ONLY,
            Self::LoyaltyPointsCredit | Self::LoyaltyPointsDebit => LOYALTY_COUNTER_ACTORS,
            Self::LoyaltyRewardRedeem => LOYALTY_REDEEM_ACTORS,
            Self::FleetDeliveryComplete => FLEET_COMPLETE_ACTORS,
            Self::FleetOfferAccept => COURIER_ONLY,
            Self::KitchenTicketProgress => KITCHEN_PROGRESS_ACTORS,
            Self::KitchenTicketCreate => KITCHEN_CREATE_ACTORS,
            Self::KitchenProductAvailability => KITCHEN_AVAILABILITY_ACTORS,
            Self::DeliveryOrderProgress
            | Self::TablesBillClose
            | Self::TablesOrderProgress
            | Self::ConnectOrderProgress => DELIVERY_STAFF,
            Self::TablesSessionOpen | Self::TablesItemTransfer | Self::TablesSessionManage => {
                TABLES_SESSION_STAFF
            }
            Self::TablesOrderPlace => TABLES_ORDER_ACTORS,
            Self::DeliveryOrderPlace
            | Self::DeliveryOrderCancel
            | Self::DeliveryOrderRate
            | Self::TablesWaiterCall => CONSUMER_ONLY,
        }
    }

    pub const fn capability(self) -> Option<Capability> {
        match self {
            Self::PublishMenu => Some(Capability::MenuPublish),
            Self::DeliveryStorefrontPublish => Some(Capability::DeliveryStorefrontPublish),
            Self::DeliveryOrderPlace => Some(Capability::DeliveryOrderCreate),
            Self::DeliveryOrderProgress => Some(Capability::DeliveryOrderManage),
            Self::DeliverySettingsUpdate => Some(Capability::DeliverySettingsManage),
            Self::TablesSessionOpen | Self::TablesWaiterCall | Self::TablesSessionManage => {
                Some(Capability::TablesSessionManage)
            }
            Self::TablesOrderPlace => Some(Capability::TablesOrderCreate),
            Self::TablesItemTransfer | Self::TablesBillClose | Self::TablesOrderProgress => {
                Some(Capability::TablesBillManage)
            }
            Self::KitchenTicketProgress | Self::KitchenProductAvailability => {
                Some(Capability::KitchenTicketManage)
            }
            Self::KitchenTicketCreate => Some(Capability::KitchenTicketCreate),
            Self::KitchenStationConfigure => Some(Capability::KitchenStationManage),
            Self::FleetDeliveryRegister => Some(Capability::FleetDeliveryCreate),
            Self::FleetDeliveryAssign | Self::FleetOfferAccept => {
                Some(Capability::FleetDeliveryAssign)
            }
            Self::FleetCourierManage => Some(Capability::FleetDriverManage),
            Self::LoyaltyPointsCredit | Self::LoyaltyPointsDebit => {
                Some(Capability::LoyaltyPointsManage)
            }
            Self::LoyaltyRewardConfigure | Self::LoyaltyRewardRedeem => {
                Some(Capability::LoyaltyRewardManage)
            }
            Self::AnalyticsReportAdvanced | Self::AnalyticsReportRead => {
                Some(Capability::AnalyticsReportsAdvanced)
            }
            Self::AnalyticsImportRun => Some(Capability::AnalyticsImport),
            Self::ConfigureCustomDomain => Some(Capability::BrandingCustomDomain),
            Self::PosSaleRegister | Self::PosStockAdjust => Some(Capability::PosSaleCreate),
            Self::PosCashRegisterOpen | Self::PosCashMovementRegister => {
                Some(Capability::PosCashRegisterManage)
            }
            Self::ConnectApiCall
            | Self::ConnectCatalogWrite
            | Self::ConnectOrderPlace
            | Self::ConnectOrderProgress
            | Self::ConnectCredentialIssue
            | Self::ConnectAutomationManage
            | Self::ConnectMcpRead => Some(Capability::ConnectApiUse),
            Self::ConnectWebhookConfigure => Some(Capability::ConnectWebhookManage),
            _ => None,
        }
    }

    pub const fn after_expiry(self) -> AfterExpiry {
        match self {
            Self::DeliveryOrderProgress
            | Self::TablesItemTransfer
            | Self::TablesBillClose
            | Self::TablesOrderProgress
            | Self::TablesSessionManage
            | Self::KitchenTicketProgress
            | Self::FleetDeliveryAssign
            | Self::PosCashMovementRegister
            | Self::ConnectOrderProgress => AfterExpiry::CompleteExisting,
            _ if self.capability().is_some() => AfterExpiry::Deny,
            _ => AfterExpiry::Allow,
        }
    }

    pub(crate) const fn requires_active_establishment(self) -> bool {
        matches!(self.after_expiry(), AfterExpiry::Deny)
    }

    pub fn permits(self, role: impl Into<ActorRole>) -> bool {
        let role = role.into();
        self.roles().contains(&role)
    }
}

/// Operational state of an establishment, independent of billing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationalStatus {
    Active,
    SuspendedAdmin,
    SuspendedSecurity,
}

impl OperationalStatus {
    pub const ALL: [Self; 3] = [Self::Active, Self::SuspendedAdmin, Self::SuspendedSecurity];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::SuspendedAdmin => "suspended_admin",
            Self::SuspendedSecurity => "suspended_security",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == raw)
    }

    /// Suspension blocks new protected commercial activity only. Unpublishing, viewing
    /// data, completing existing work and regularizing the subscription stay available.
    pub const fn blocks(self, operation: Operation) -> bool {
        !matches!(self, Self::Active) && operation.requires_active_establishment()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_are_separate_from_capabilities() {
        assert!(Operation::PublishMenu.permits(MemberRole::Manager));
        assert!(!Operation::ManageBilling.permits(MemberRole::Manager));
        assert!(Operation::ManageBilling.permits(MemberRole::Owner));
        assert!(Operation::DeliveryOrderProgress.permits(MemberRole::Cashier));
        assert!(Operation::DeliveryOrderProgress.permits(MemberRole::Waiter));
        assert!(!Operation::DeliveryOrderRefund.permits(MemberRole::Cashier));
        assert!(Operation::DeliveryOrderPlace.permits(ActorRole::Consumer));
        assert!(!Operation::DeliveryOrderPlace.permits(MemberRole::Owner));
        assert_eq!(Operation::ManageBilling.capability(), None);
        assert_eq!(
            Operation::PublishMenu.capability(),
            Some(Capability::MenuPublish)
        );
        assert_eq!(
            Operation::DeliveryOrderProgress.after_expiry(),
            AfterExpiry::CompleteExisting
        );
    }

    #[test]
    fn suspension_only_blocks_new_commercial_activity() {
        for status in [
            OperationalStatus::SuspendedAdmin,
            OperationalStatus::SuspendedSecurity,
        ] {
            assert!(status.blocks(Operation::PublishMenu));
            assert!(status.blocks(Operation::DeliveryOrderPlace));
            assert!(status.blocks(Operation::DeliveryStorefrontPublish));
            assert!(!status.blocks(Operation::UnpublishMenu));
            assert!(!status.blocks(Operation::DeliveryStorefrontUnpublish));
            assert!(!status.blocks(Operation::DeliveryOrderProgress));
            assert!(!status.blocks(Operation::DeliveryOrderRefund));
            assert!(!status.blocks(Operation::DeliveryOrderCancel));
            assert!(!status.blocks(Operation::ManageBilling));
        }
        assert!(!OperationalStatus::Active.blocks(Operation::PublishMenu));
        assert_eq!(MemberRole::parse("manager"), Some(MemberRole::Manager));
        assert_eq!(MemberRole::parse("cashier"), Some(MemberRole::Cashier));
        assert_eq!(MemberRole::parse("waiter"), Some(MemberRole::Waiter));
        assert_eq!(MemberRole::parse("consumer"), None);
        assert_eq!(ActorRole::parse("consumer"), Some(ActorRole::Consumer));
        assert_eq!(MemberRole::parse("admin"), None);
    }
}
