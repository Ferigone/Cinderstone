// SPDX-License-Identifier: GPL-2.0-only
//! Where player damage ends today.
//!
//! A survival player meets the same sources as in vanilla, but health, death
//! and respawn have no owner in Main yet (issue #54). Every request therefore
//! has the result of a refused `LivingEntity.hurt`: `false`, with no health
//! change, sound, knockback or exhaustion. The first request of each source is
//! logged, so the missing damage is visible to the operator.
use serde_json::json;
use std::{collections::BTreeSet, sync::Mutex};

static REPORTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// `Entity.hurt(source, amount)`. The caller has already excluded the players
/// that vanilla makes immune to the source.
pub(super) fn hurt(id: i32, source: &str, amount: f32) -> bool {
    let mut reported = REPORTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if reported.insert(source.to_owned()) {
        eprintln!(
            "{}",
            json!({"event":"player_damage_unavailable","source":source,"entity_id":id,"amount":amount})
        );
    }
    false
}
