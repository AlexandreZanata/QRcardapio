//! Pure domain rules for establishment team management and link invitations (ADR-022).

use crate::domain::entitlements::MemberRole;
use crate::error::{AppError, AppResult};

pub const INVITE_TTL_DAYS: i64 = 7;
pub const INVITE_RETENTION_DAYS: i64 = 30;
pub const MAX_PENDING_INVITATIONS: i64 = 30;
pub const MAX_LABEL_CHARS: usize = 60;

/// Roles that can be invited or assigned via the team page (`owner` is never invitable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitableRole {
    Manager,
    Cashier,
    Waiter,
    KitchenOperator,
    Courier,
}

impl InvitableRole {
    pub const ALL: [Self; 5] = [
        Self::Manager,
        Self::Cashier,
        Self::Waiter,
        Self::KitchenOperator,
        Self::Courier,
    ];

    pub const fn as_str(self) -> &'static str {
        self.into_member_role().as_str()
    }

    pub const fn into_member_role(self) -> MemberRole {
        match self {
            Self::Manager => MemberRole::Manager,
            Self::Cashier => MemberRole::Cashier,
            Self::Waiter => MemberRole::Waiter,
            Self::KitchenOperator => MemberRole::KitchenOperator,
            Self::Courier => MemberRole::Courier,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == raw)
    }

    pub const fn is_manager(self) -> bool {
        matches!(self, Self::Manager)
    }
}

/// Event action for `MemberRoleChanged` v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberChangeAction {
    Joined,
    Changed,
    Removed,
}

impl MemberChangeAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Joined => "joined",
            Self::Changed => "changed",
            Self::Removed => "removed",
        }
    }
}

/// Whether `actor` may invite, change, or remove `target` role.
/// Owners manage every role except `owner`. Managers manage only operational staff roles.
pub const fn can_manage_role(actor: MemberRole, target: MemberRole) -> bool {
    match (actor, target) {
        (MemberRole::Owner, MemberRole::Owner) => false,
        (MemberRole::Owner, _) => true,
        (
            MemberRole::Manager,
            MemberRole::Cashier
            | MemberRole::Waiter
            | MemberRole::KitchenOperator
            | MemberRole::Courier,
        ) => true,
        _ => false,
    }
}

/// Roles that `actor` may assign or invite.
pub fn manageable_roles(actor: MemberRole) -> Vec<InvitableRole> {
    InvitableRole::ALL
        .into_iter()
        .filter(|role| can_manage_role(actor, role.into_member_role()))
        .collect()
}

/// What happens when an account with `existing` role opens an invitation for `invited`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptanceEffect {
    Join,
    ChangeRole,
    AlreadyMember,
    AlreadyHigherRole,
}

pub fn evaluate_acceptance(
    existing: Option<MemberRole>,
    existing_courier_id: Option<&str>,
    invited: InvitableRole,
    invited_courier_id: Option<&str>,
) -> AcceptanceEffect {
    let Some(current) = existing else {
        return AcceptanceEffect::Join;
    };
    let target = invited.into_member_role();
    match current {
        MemberRole::Owner => AcceptanceEffect::AlreadyHigherRole,
        MemberRole::Manager if invited.is_manager() => AcceptanceEffect::AlreadyMember,
        MemberRole::Manager => AcceptanceEffect::AlreadyHigherRole,
        MemberRole::Courier if target == MemberRole::Courier => {
            if existing_courier_id.is_some() && existing_courier_id == invited_courier_id {
                AcceptanceEffect::AlreadyMember
            } else {
                AcceptanceEffect::ChangeRole
            }
        }
        role if role == target => AcceptanceEffect::AlreadyMember,
        _ => AcceptanceEffect::ChangeRole,
    }
}

/// Validates and trims the optional invitation label (at most 60 characters).
pub fn validate_label(raw: &str) -> AppResult<String> {
    let cleaned: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
    if cleaned.chars().count() > MAX_LABEL_CHARS {
        return Err(AppError::Validation("team.error.invalid_label"));
    }
    Ok(cleaned)
}

/// Strict syntax check for a 32-byte URL-safe base64 (no padding) invitation token.
pub fn is_valid_invite_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Builds a WhatsApp share URL opened only by the owner's click.
pub fn whatsapp_share_url(message: &str) -> String {
    format!("https://wa.me/?text={}", percent_encode(message))
}

/// RFC 3986 percent-encoding for query values.
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_management_matrix() {
        assert!(!can_manage_role(MemberRole::Owner, MemberRole::Owner));
        assert!(can_manage_role(MemberRole::Owner, MemberRole::Manager));
        assert!(can_manage_role(MemberRole::Owner, MemberRole::Cashier));
        assert!(can_manage_role(MemberRole::Owner, MemberRole::Waiter));
        assert!(can_manage_role(
            MemberRole::Owner,
            MemberRole::KitchenOperator
        ));
        assert!(can_manage_role(MemberRole::Owner, MemberRole::Courier));

        assert!(!can_manage_role(MemberRole::Manager, MemberRole::Owner));
        assert!(!can_manage_role(MemberRole::Manager, MemberRole::Manager));
        assert!(can_manage_role(MemberRole::Manager, MemberRole::Cashier));
        assert!(can_manage_role(MemberRole::Manager, MemberRole::Waiter));
        assert!(can_manage_role(
            MemberRole::Manager,
            MemberRole::KitchenOperator
        ));
        assert!(can_manage_role(MemberRole::Manager, MemberRole::Courier));

        for staff in [
            MemberRole::Cashier,
            MemberRole::Waiter,
            MemberRole::KitchenOperator,
            MemberRole::Courier,
        ] {
            assert!(!can_manage_role(staff, MemberRole::Waiter));
            assert!(manageable_roles(staff).is_empty());
        }
        assert!(InvitableRole::parse("owner").is_none());
        assert_eq!(
            InvitableRole::parse("manager"),
            Some(InvitableRole::Manager)
        );
    }

    #[test]
    fn acceptance_matrix_protects_higher_roles() {
        assert_eq!(
            evaluate_acceptance(None, None, InvitableRole::Waiter, None),
            AcceptanceEffect::Join
        );
        assert_eq!(
            evaluate_acceptance(Some(MemberRole::Owner), None, InvitableRole::Manager, None),
            AcceptanceEffect::AlreadyHigherRole
        );
        assert_eq!(
            evaluate_acceptance(Some(MemberRole::Manager), None, InvitableRole::Waiter, None),
            AcceptanceEffect::AlreadyHigherRole
        );
        assert_eq!(
            evaluate_acceptance(
                Some(MemberRole::Manager),
                None,
                InvitableRole::Manager,
                None
            ),
            AcceptanceEffect::AlreadyMember
        );
        assert_eq!(
            evaluate_acceptance(Some(MemberRole::Waiter), None, InvitableRole::Cashier, None),
            AcceptanceEffect::ChangeRole
        );
        assert_eq!(
            evaluate_acceptance(Some(MemberRole::Waiter), None, InvitableRole::Manager, None),
            AcceptanceEffect::ChangeRole
        );
        assert_eq!(
            evaluate_acceptance(Some(MemberRole::Waiter), None, InvitableRole::Waiter, None),
            AcceptanceEffect::AlreadyMember
        );
        assert_eq!(
            evaluate_acceptance(
                Some(MemberRole::Courier),
                Some("c1"),
                InvitableRole::Courier,
                Some("c1")
            ),
            AcceptanceEffect::AlreadyMember
        );
        assert_eq!(
            evaluate_acceptance(
                Some(MemberRole::Courier),
                Some("c1"),
                InvitableRole::Courier,
                Some("c2")
            ),
            AcceptanceEffect::ChangeRole
        );
    }

    #[test]
    fn label_token_and_whatsapp_encoding() {
        assert_eq!(validate_label("  João, noite\n ").unwrap(), "João, noite");
        assert!(validate_label(&"a".repeat(61)).is_err());
        assert_eq!(validate_label(&"a".repeat(60)).unwrap().chars().count(), 60);
        assert!(!is_valid_invite_token("short"));
        assert!(!is_valid_invite_token(&"a".repeat(44)));
        assert!(is_valid_invite_token(
            &"Ab0-_"
                .repeat(8)
                .chars()
                .chain("xyz".chars())
                .collect::<String>()
        ));
        let url = whatsapp_share_url("Olá! https://qrcardapio.com.br/invite/abc");
        assert_eq!(
            url,
            "https://wa.me/?text=Ol%C3%A1%21%20https%3A%2F%2Fqrcardapio.com.br%2Finvite%2Fabc"
        );
    }
}
