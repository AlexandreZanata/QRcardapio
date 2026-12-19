//! View models shared by the subscription journey: sign-up, onboarding and
//! checkout show the plan the visitor picked on the landing page.

use crate::domain::billing::BillingPlan;

use super::billing::PlanOffer;

/// The period chosen on the landing page plus every period it can switch to.
pub struct JourneyPlan {
    pub selected: PlanOffer,
    pub options: [PlanOffer; 3],
}

impl JourneyPlan {
    pub fn new(plan: BillingPlan) -> Self {
        Self {
            selected: PlanOffer::new(plan, plan.price()),
            options: PlanOffer::catalog(),
        }
    }
}
