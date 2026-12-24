// SPDX-License-Identifier: GPL-2.0-only
//! Where player damage ends today.
//!
//! A survival player meets the same sources as in vanilla, but health, death
//! and respawn have no owner in Main yet (issue #54). Every request therefore
//! has the result of a refused `LivingEntity.hurt`: `false`, with no health
//! change, sound, knockback or exhaustion. The first request of each source is
//! logged, so the missing damage is visible to the operator.
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct PlayerDamageBoundary {
    reported: BTreeSet<&'static str>,
}
impl PlayerDamageBoundary {
    /// `Entity.hurt(source, amount)`. The caller has already excluded the
    /// players that vanilla makes immune to the source.
    pub(super) fn hurt(&mut self, id: i32, source: &'static str, amount: f32) -> bool {
        if self.reported.insert(source) {
            eprintln!(
                "{}",
                json!({"event":"player_damage_unavailable","source":source,"entity_id":id,"amount":amount})
            );
        }
        false
    }
}
