//! Closed vocabulary for the per-establishment audit log (`establishment_audit_entries`).

pub const AUDIT_RETENTION_DAYS: i64 = 180;
pub const AUDIT_PAGE_SIZE: usize = 50;
pub const AUDIT_MAX_NAME_CHARS: usize = 100;
pub const AUDIT_PRUNE_BATCH: i64 = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorKind {
    Member,
    Assistant,
    Integration,
    KitchenScreen,
    Platform,
}

impl ActorKind {
    pub const ALL: [Self; 5] = [
        Self::Member,
        Self::Assistant,
        Self::Integration,
        Self::KitchenScreen,
        Self::Platform,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::Assistant => "assistant",
            Self::Integration => "integration",
            Self::KitchenScreen => "kitchen_screen",
            Self::Platform => "platform",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Actor<'a> {
    pub kind: ActorKind,
    pub account_id: Option<&'a str>,
}

impl<'a> Actor<'a> {
    pub const fn member(account_id: &'a str) -> Self {
        Self {
            kind: ActorKind::Member,
            account_id: Some(account_id),
        }
    }

    pub const fn assistant(account_id: &'a str) -> Self {
        Self {
            kind: ActorKind::Assistant,
            account_id: Some(account_id),
        }
    }

    pub const fn integration() -> Self {
        Self {
            kind: ActorKind::Integration,
            account_id: None,
        }
    }

    pub const fn kitchen_screen() -> Self {
        Self {
            kind: ActorKind::KitchenScreen,
            account_id: None,
        }
    }

    pub const fn platform() -> Self {
        Self {
            kind: ActorKind::Platform,
            account_id: None,
        }
    }

    pub fn to_owned(self) -> OwnedActor {
        OwnedActor {
            kind: self.kind,
            account_id: self.account_id.map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedActor {
    pub kind: ActorKind,
    pub account_id: Option<String>,
}

impl OwnedActor {
    pub fn as_actor(&self) -> Actor<'_> {
        Actor {
            kind: self.kind,
            account_id: self.account_id.as_deref(),
        }
    }
}

/// Establishment target paired with an optional actor. When `actor` is `None` (seed, bench,
/// tests, or system republications), no audit row is written.
#[derive(Debug, Clone, Copy)]
pub struct AuditScope<'a> {
    pub est_id: &'a str,
    pub actor: Option<Actor<'a>>,
}

impl<'a> AuditScope<'a> {
    pub const fn system(est_id: &'a str) -> Self {
        Self {
            est_id,
            actor: None,
        }
    }

    pub const fn with_actor(est_id: &'a str, actor: Actor<'a>) -> Self {
        Self {
            est_id,
            actor: Some(actor),
        }
    }
}

impl<'a> From<&'a str> for AuditScope<'a> {
    fn from(est_id: &'a str) -> Self {
        Self::system(est_id)
    }
}

impl<'a> From<&'a String> for AuditScope<'a> {
    fn from(est_id: &'a String) -> Self {
        Self::system(est_id.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    MenuPublished,
    MenuUnpublished,
    ProductCreated,
    ProductRemoved,
    ProductPrice,
    ProductAvailability,
    CategoryCreated,
    CategoryRemoved,
    SettingsChanged,
    HoursChanged,
    CoverChanged,
    AddressChanged,
    TeamChanged,
    DataExported,
    PlatformAccess,
}

impl AuditAction {
    pub const ALL: [Self; 15] = [
        Self::MenuPublished,
        Self::MenuUnpublished,
        Self::ProductCreated,
        Self::ProductRemoved,
        Self::ProductPrice,
        Self::ProductAvailability,
        Self::CategoryCreated,
        Self::CategoryRemoved,
        Self::SettingsChanged,
        Self::HoursChanged,
        Self::CoverChanged,
        Self::AddressChanged,
        Self::TeamChanged,
        Self::DataExported,
        Self::PlatformAccess,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MenuPublished => "menu.published",
            Self::MenuUnpublished => "menu.unpublished",
            Self::ProductCreated => "product.created",
            Self::ProductRemoved => "product.removed",
            Self::ProductPrice => "product.price",
            Self::ProductAvailability => "product.availability",
            Self::CategoryCreated => "category.created",
            Self::CategoryRemoved => "category.removed",
            Self::SettingsChanged => "settings.changed",
            Self::HoursChanged => "hours.changed",
            Self::CoverChanged => "cover.changed",
            Self::AddressChanged => "address.changed",
            Self::TeamChanged => "team.changed",
            Self::DataExported => "data.exported",
            Self::PlatformAccess => "platform.access",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.as_str() == raw)
    }
}

/// Prepared audit entry. `details_json` carries only structural tokens (field names, new
/// availability flag, role, offer code, or action verb), never free text or personal data.
#[derive(Debug, Clone)]
pub struct NewAuditEntry<'a> {
    pub action: AuditAction,
    pub subject_kind: Option<&'a str>,
    pub subject_id: Option<&'a str>,
    pub subject_name: Option<String>,
    pub old_centavos: Option<i64>,
    pub new_centavos: Option<i64>,
    pub quantity: Option<i64>,
    pub details_json: Option<String>,
}

impl<'a> NewAuditEntry<'a> {
    pub const fn new(action: AuditAction) -> Self {
        Self {
            action,
            subject_kind: None,
            subject_id: None,
            subject_name: None,
            old_centavos: None,
            new_centavos: None,
            quantity: None,
            details_json: None,
        }
    }

    pub const fn subject(mut self, kind: &'a str, id: &'a str) -> Self {
        self.subject_kind = Some(kind);
        self.subject_id = Some(id);
        self
    }

    /// Snapshot of the subject name, written only when the subject row is being deleted.
    pub fn removed_name(mut self, name: &str) -> Self {
        self.subject_name = Some(truncate_name(name));
        self
    }

    pub const fn prices(mut self, old_centavos: i64, new_centavos: i64) -> Self {
        self.old_centavos = Some(old_centavos);
        self.new_centavos = Some(new_centavos);
        self
    }

    pub const fn quantity(mut self, quantity: i64) -> Self {
        self.quantity = Some(quantity);
        self
    }

    pub fn details(mut self, details: serde_json::Value) -> Self {
        self.details_json = Some(details.to_string());
        self
    }
}

pub fn truncate_name(raw: &str) -> String {
    raw.chars().take(AUDIT_MAX_NAME_CHARS).collect()
}

/// Cursor encoding `(created_at_ms, id)` for stable keyset pagination across equal timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditCursor {
    pub created_at_ms: i64,
    pub id: String,
}

impl AuditCursor {
    pub fn encode(&self) -> String {
        format!("{}-{}", self.created_at_ms, self.id)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (ts, id) = raw.trim().split_once('-')?;
        let created_at_ms = ts.parse::<i64>().ok()?;
        if id.is_empty() || id.len() > 64 {
            return None;
        }
        Some(Self {
            created_at_ms,
            id: id.to_owned(),
        })
    }
}
