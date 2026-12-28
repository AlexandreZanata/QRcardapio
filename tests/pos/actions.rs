//! What a member does at the counter, through the use cases the handlers call.

use qrcardapio::application::pos::closing::{CloseSessionInput, close_session};
use qrcardapio::application::pos::movements::{
    RegisterMovementInput, RegisteredMovement, register_movement,
};
use qrcardapio::application::pos::sale_cancellation::{CancelSaleInput, cancel_sale};
use qrcardapio::application::pos::sale_refunds::{RefundSaleInput, refund_sale};
use qrcardapio::application::pos::sales::{RegisterSaleInput, RegisterSaleResult, register_sale};
use qrcardapio::application::pos::sessions::{OpenSessionInput, open_session, start_counting};
use qrcardapio::domain::commerce::order::CancelReason;
use qrcardapio::domain::commerce::order_payment::{OrderPayment, RefundReason};
use qrcardapio::domain::pos::CashMovementKind;
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::error::AppResult;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::order_payments;
use qrcardapio::infrastructure::database::queries::pos_sessions::PosCashSession;
use uuid::Uuid;

use crate::harness::{ENFORCED, Member, Pos, Sale};

impl Pos {
    /// Opens the first register for the owner.
    pub async fn open_own(&self, opening_float_centavos: i64) -> PosCashSession {
        self.open(&self.owner, &self.register_id, opening_float_centavos)
            .await
            .unwrap()
    }

    pub async fn open(
        &self,
        member: &Member,
        register_id: &str,
        opening_float_centavos: i64,
    ) -> AppResult<PosCashSession> {
        open_session(
            &self.pool,
            &self.catalog,
            ENFORCED,
            OpenSessionInput {
                establishment_id: &self.est,
                actor_account_id: member.id(),
                actor_role: member.role,
                cash_register_id: register_id,
                opening_float_centavos,
            },
        )
        .await
    }

    pub async fn sell(&self, member: &Member, sale: Sale<'_>) -> AppResult<RegisterSaleResult> {
        register_sale(
            &self.pool,
            &self.catalog,
            ENFORCED,
            &self.passwords,
            RegisterSaleInput {
                establishment_id: &self.est,
                establishment_name: "Commercial Test",
                cash_session_id: sale.session_id,
                actor_account_id: member.id(),
                actor_role: member.role,
                locale: Locale::PtBr,
                idempotency_key: sale.key,
                lines: sale.lines,
                order_discount: sale.order_discount,
                discount_reason: "",
                approver_email: sale.approver.map(|(email, _)| email),
                approver_password: sale.approver.map(|(_, password)| password),
                tenders: sale.tenders,
                password_approval: false,
                offline_sold_at: None,
                complete_now: sale.complete_now,
            },
        )
        .await
    }

    pub async fn payment(&self, order_id: &str) -> OrderPayment {
        order_payments::current(&self.pool, &self.est, order_id)
            .await
            .unwrap()
            .unwrap()
    }

    /// Refunds with the payment version that is current now.
    pub async fn refund(
        &self,
        member: &Member,
        order_id: &str,
        method: TenderMethod,
        amount_centavos: i64,
        cash_session_id: Option<&str>,
    ) -> AppResult<String> {
        let version = self.payment(order_id).await.version;
        refund_sale(
            &self.pool,
            &self.catalog,
            ENFORCED,
            RefundSaleInput {
                establishment_id: &self.est,
                order_id,
                actor_account_id: member.id(),
                actor_role: member.role,
                method,
                amount_centavos,
                reason: RefundReason::CustomerRequest,
                expected_payment_version: version,
                cash_session_id,
            },
        )
        .await
    }

    pub async fn cancel(&self, member: &Member, order_id: &str) -> AppResult<String> {
        cancel_sale(
            &self.pool,
            &self.catalog,
            ENFORCED,
            CancelSaleInput {
                establishment_id: &self.est,
                order_id,
                actor_account_id: member.id(),
                actor_role: member.role,
                locale: Locale::Es,
                reason: CancelReason::ItemUnavailable,
                cash_session_id: None,
            },
        )
        .await
    }

    pub async fn move_cash(
        &self,
        member: &Member,
        session: &PosCashSession,
        kind: CashMovementKind,
        amount_centavos: i64,
    ) -> AppResult<String> {
        let form = Uuid::now_v7().to_string();
        self.submit_movement(member, session, &form, kind, amount_centavos)
            .await
            .map(|movement| movement.id)
    }

    /// Submits the movement form that was rendered with this key.
    pub async fn submit_movement(
        &self,
        member: &Member,
        session: &PosCashSession,
        idempotency_key: &str,
        kind: CashMovementKind,
        amount_centavos: i64,
    ) -> AppResult<RegisteredMovement> {
        register_movement(
            &self.pool,
            &self.catalog,
            ENFORCED,
            &self.passwords,
            RegisterMovementInput {
                establishment_id: &self.est,
                session_id: &session.id,
                actor_account_id: member.id(),
                actor_role: member.role,
                idempotency_key,
                kind,
                amount_centavos,
                reason: "Teste",
                password_approval: false,
                approver_email: None,
                approver_password: None,
            },
        )
        .await
    }

    pub async fn count(
        &self,
        member: &Member,
        session: &PosCashSession,
    ) -> AppResult<PosCashSession> {
        start_counting(
            &self.pool,
            &self.catalog,
            ENFORCED,
            &self.est,
            &session.id,
            session.version,
            member.id(),
            member.role,
        )
        .await
    }

    /// Closes a counted session with these cash, Pix and card amounts.
    pub async fn close(
        &self,
        member: &Member,
        counted: &PosCashSession,
        [cash, pix, card]: [i64; 3],
        close_notes: &str,
    ) -> AppResult<PosCashSession> {
        close_session(
            &self.pool,
            &self.catalog,
            ENFORCED,
            CloseSessionInput {
                establishment_id: &self.est,
                session_id: &counted.id,
                expected_version: counted.version,
                actor_account_id: member.id(),
                actor_role: member.role,
                counted_cash_centavos: cash,
                counted_pix_centavos: pix,
                counted_card_centavos: card,
                close_notes,
            },
        )
        .await
    }
}
