//! Pure domain definitions for phone Web Push notifications (QR Core `notifications`, ADR-035).

pub const MAX_DEVICES_PER_ACCOUNT: usize = 5;
pub const MAX_SUBS_PER_ORDER: usize = 2;
pub const MAX_PENDING_QUEUE_PER_EST: i64 = 300;
pub const MAX_IN_FLIGHT_TOTAL: usize = 16;
pub const MAX_IN_FLIGHT_PER_PROVIDER: usize = 4;
pub const MAX_IN_FLIGHT_PER_EST: i64 = 3;
pub const MAX_ATTEMPTS: i64 = 8;
pub const LEASE_SECONDS: i64 = 30;
/// A push service may say that an address it has just created is gone (Google was seen to do it for
/// more than 6 s). While the browser gave the address, or a notice reached it, less than this time
/// ago, that answer only delays the notice.
pub const NEW_ADDRESS_SECONDS: i64 = 60;
pub const TEST_COOLDOWN_SECONDS: i64 = 10;
pub const TABLE_CALL_DEDUPE_SECONDS: i64 = 30;
pub const ORDER_SUB_GRACE_AFTER_END_SECS: i64 = 10 * 60;
pub const ORDER_SUB_MAX_AFTER_END_SECS: i64 = 24 * 3600;
pub const ORDER_SUB_MAX_AGE_SECS: i64 = 20 * 24 * 3600;
pub const QUEUE_RETENTION_SECS: i64 = 7 * 24 * 3600;
pub const MAX_TTL_SECONDS: i64 = 86_400;

pub const TEAM_HOME_PATH: &str = "/dashboard/notifications";
pub const TEAM_PATHS: &[&str] = &[
    "/dashboard/notifications",
    "/dashboard/delivery/orders",
    "/dashboard/integrations/orders",
    "/dashboard/tables",
    "/dashboard/pos",
    "/dashboard/delivery/ratings",
];
pub const COURIER_HOME_PATH: &str = "/courier";
pub const COURIER_PATHS: &[&str] = &["/courier"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    Team,
    Courier,
}

impl Surface {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::Courier => "courier",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "team" => Some(Self::Team),
            "courier" => Some(Self::Courier),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PushProvider {
    Google,
    Mozilla,
    Apple,
    Windows,
}

impl PushProvider {
    pub const ALL: [Self; 4] = [Self::Google, Self::Mozilla, Self::Apple, Self::Windows];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Mozilla => "mozilla",
            Self::Apple => "apple",
            Self::Windows => "windows",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "google" => Some(Self::Google),
            "mozilla" => Some(Self::Mozilla),
            "apple" => Some(Self::Apple),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }

    /// Maps an already-validated push service endpoint host to its concurrency bucket.
    pub fn from_endpoint(endpoint: &str) -> Option<Self> {
        let host = endpoint
            .strip_prefix("https://")?
            .split('/')
            .next()?
            .to_ascii_lowercase();
        if host == "fcm.googleapis.com" {
            Some(Self::Google)
        } else if host == "updates.push.services.mozilla.com" {
            Some(Self::Mozilla)
        } else if host.ends_with(".push.apple.com") {
            Some(Self::Apple)
        } else if host.ends_with(".notify.windows.com") {
            Some(Self::Windows)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotificationKind {
    CourierOffer,
    CourierAssigned,
    CourierTrip,
    CourierRemoved,
    NewOrder,
    OrderCancelled,
    PaymentRefunded,
    LowRating,
    TableCall,
    CustomerAccepted,
    CustomerRejected,
    CustomerCancelled,
    CustomerReady,
    CustomerOnTheWay,
    Test,
}

impl NotificationKind {
    pub const TEAM_CONFIGURABLE: [Self; 5] = [
        Self::NewOrder,
        Self::OrderCancelled,
        Self::PaymentRefunded,
        Self::LowRating,
        Self::TableCall,
    ];

    pub const COURIER_ALL: [Self; 4] = [
        Self::CourierOffer,
        Self::CourierAssigned,
        Self::CourierTrip,
        Self::CourierRemoved,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CourierOffer => "courier_offer",
            Self::CourierAssigned => "courier_assigned",
            Self::CourierTrip => "courier_trip",
            Self::CourierRemoved => "courier_removed",
            Self::NewOrder => "new_order",
            Self::OrderCancelled => "order_cancelled",
            Self::PaymentRefunded => "payment_refunded",
            Self::LowRating => "low_rating",
            Self::TableCall => "table_call",
            Self::CustomerAccepted => "customer_accepted",
            Self::CustomerRejected => "customer_rejected",
            Self::CustomerCancelled => "customer_cancelled",
            Self::CustomerReady => "customer_ready",
            Self::CustomerOnTheWay => "customer_on_the_way",
            Self::Test => "test",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "courier_offer" => Some(Self::CourierOffer),
            "courier_assigned" => Some(Self::CourierAssigned),
            "courier_trip" => Some(Self::CourierTrip),
            "courier_removed" => Some(Self::CourierRemoved),
            "new_order" => Some(Self::NewOrder),
            "order_cancelled" => Some(Self::OrderCancelled),
            "payment_refunded" => Some(Self::PaymentRefunded),
            "low_rating" => Some(Self::LowRating),
            "table_call" => Some(Self::TableCall),
            "customer_accepted" => Some(Self::CustomerAccepted),
            "customer_rejected" => Some(Self::CustomerRejected),
            "customer_cancelled" => Some(Self::CustomerCancelled),
            "customer_ready" => Some(Self::CustomerReady),
            "customer_on_the_way" => Some(Self::CustomerOnTheWay),
            "test" => Some(Self::Test),
            _ => None,
        }
    }

    pub const fn surface(self) -> Option<Surface> {
        match self {
            Self::CourierOffer
            | Self::CourierAssigned
            | Self::CourierTrip
            | Self::CourierRemoved => Some(Surface::Courier),
            Self::NewOrder
            | Self::OrderCancelled
            | Self::PaymentRefunded
            | Self::LowRating
            | Self::TableCall
            | Self::Test => Some(Surface::Team),
            Self::CustomerAccepted
            | Self::CustomerRejected
            | Self::CustomerCancelled
            | Self::CustomerReady
            | Self::CustomerOnTheWay => None,
        }
    }

    pub const fn urgency(self) -> &'static str {
        match self {
            Self::CourierOffer
            | Self::CourierAssigned
            | Self::CourierTrip
            | Self::NewOrder
            | Self::TableCall => "high",
            Self::CourierRemoved
            | Self::OrderCancelled
            | Self::PaymentRefunded
            | Self::LowRating
            | Self::CustomerAccepted
            | Self::CustomerRejected
            | Self::CustomerCancelled
            | Self::CustomerReady
            | Self::CustomerOnTheWay
            | Self::Test => "normal",
        }
    }

    /// Default queue lifetime in seconds for kinds without an external deadline.
    pub const fn default_lifetime_secs(self) -> i64 {
        match self {
            Self::CourierOffer => 10 * 60,
            Self::CourierAssigned | Self::CourierTrip => 30 * 60,
            Self::CourierRemoved => 3600,
            Self::NewOrder => 30 * 60,
            Self::OrderCancelled => 3600,
            Self::PaymentRefunded => 6 * 3600,
            Self::LowRating => 12 * 3600,
            Self::TableCall => 10 * 60,
            Self::CustomerAccepted
            | Self::CustomerRejected
            | Self::CustomerCancelled
            | Self::CustomerReady => 2 * 3600,
            Self::CustomerOnTheWay => 3600,
            Self::Test => 2 * 60,
        }
    }

    pub const fn is_customer(self) -> bool {
        matches!(
            self,
            Self::CustomerAccepted
                | Self::CustomerRejected
                | Self::CustomerCancelled
                | Self::CustomerReady
                | Self::CustomerOnTheWay
        )
    }

    pub const fn is_courier(self) -> bool {
        matches!(
            self,
            Self::CourierOffer | Self::CourierAssigned | Self::CourierTrip | Self::CourierRemoved
        )
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::NewOrder => "notify.kind.new_order",
            Self::OrderCancelled => "notify.kind.order_cancelled",
            Self::PaymentRefunded => "notify.kind.payment_refunded",
            Self::LowRating => "notify.kind.low_rating",
            Self::TableCall => "notify.kind.table_call",
            _ => "notify.title",
        }
    }

    pub const fn hint_key(self) -> &'static str {
        match self {
            Self::NewOrder => "notify.kind_hint.new_order",
            Self::OrderCancelled => "notify.kind_hint.order_cancelled",
            Self::PaymentRefunded => "notify.kind_hint.payment_refunded",
            Self::LowRating => "notify.kind_hint.low_rating",
            Self::TableCall => "notify.kind_hint.table_call",
            _ => "notify.subtitle",
        }
    }
}

/// Maps an HTTP User-Agent string to coarse allowlisted tokens. Never stores the raw header.
pub fn parse_device_label(user_agent: &str) -> (&'static str, &'static str) {
    let ua = user_agent.to_ascii_lowercase();
    let system = if ua.contains("iphone") || ua.contains("ipad") || ua.contains("ipod") {
        "ios"
    } else if ua.contains("android") {
        "android"
    } else if ua.contains("windows") {
        "windows"
    } else if ua.contains("mac os x") || ua.contains("macintosh") {
        "macos"
    } else if ua.contains("linux") {
        "linux"
    } else {
        "other"
    };
    let browser = if ua.contains("edg/") || ua.contains("edga/") || ua.contains("edgios/") {
        "edge"
    } else if ua.contains("firefox/") || ua.contains("fxios/") {
        "firefox"
    } else if ua.contains("chrome/") || ua.contains("crios/") {
        "chrome"
    } else if ua.contains("safari/") {
        "safari"
    } else {
        "other"
    };
    (browser, system)
}

/// Maps an order channel to the dashboard page opened when a team member taps a notice.
pub fn team_order_path(channel: &str) -> Option<&'static str> {
    match channel {
        "delivery" | "pickup" => Some("/dashboard/delivery/orders"),
        "external" => Some("/dashboard/integrations/orders"),
        "table" => Some("/dashboard/tables"),
        "counter" => Some("/dashboard/pos"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_providers_and_device_labels_without_raw_ua() {
        assert_eq!(
            PushProvider::from_endpoint("https://fcm.googleapis.com/fcm/send/abc"),
            Some(PushProvider::Google)
        );
        assert_eq!(
            PushProvider::from_endpoint("https://updates.push.services.mozilla.com/wpush/v2/x"),
            Some(PushProvider::Mozilla)
        );
        assert_eq!(
            PushProvider::from_endpoint("https://web.push.apple.com/QAbc"),
            Some(PushProvider::Apple)
        );
        assert_eq!(
            PushProvider::from_endpoint("https://wns2-bl2p.notify.windows.com/w/?token=1"),
            Some(PushProvider::Windows)
        );
        assert_eq!(
            parse_device_label("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0) Safari/604.1"),
            ("safari", "ios")
        );
        assert_eq!(
            parse_device_label("Mozilla/5.0 (Linux; Android 14) Chrome/126.0"),
            ("chrome", "android")
        );
        assert_eq!(
            parse_device_label("Mozilla/5.0 (Windows NT 10.0) Edg/126.0 Chrome/126.0"),
            ("edge", "windows")
        );
        assert_eq!(NotificationKind::CourierOffer.urgency(), "high");
        assert_eq!(NotificationKind::CourierAssigned.urgency(), "high");
        assert_eq!(NotificationKind::NewOrder.urgency(), "high");
        assert_eq!(NotificationKind::TableCall.urgency(), "high");
        assert_eq!(NotificationKind::CourierRemoved.urgency(), "normal");
        assert_eq!(NotificationKind::PaymentRefunded.urgency(), "normal");
    }
}
