// SPDX-License-Identifier: GPL-2.0-only
//! `MobEffects`: the 39 status effects of Minecraft Java 1.21, by registry ID.

use super::{attribute_instance::Operation, instance::EffectInstance};
use crate::combat::attributes::PlayerAttribute;
use crate::metadata::Particle;
use crate::protocol::Writer;
use anyhow::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Beneficial,
    Harmful,
    Neutral,
}

#[derive(Debug)]
pub struct EffectDef {
    pub name: &'static str,
    pub category: Category,
    pub color: i32,
    pub instantaneous: bool,
    /// Particle type; `entity_effect` also carries the colour.
    pub particle: i32,
    pub blend_ticks: i32,
    /// The modifier `minecraft:effect.<name>` for amplifier 0.
    pub modifier: Option<(PlayerAttribute, f64, Operation)>,
}

const ENTITY_EFFECT: i32 = 20;

pub const SPEED: i32 = 0;
pub const SLOWNESS: i32 = 1;
pub const HASTE: i32 = 2;
pub const MINING_FATIGUE: i32 = 3;
pub const STRENGTH: i32 = 4;
pub const INSTANT_HEALTH: i32 = 5;
pub const INSTANT_DAMAGE: i32 = 6;
pub const JUMP_BOOST: i32 = 7;
pub const NAUSEA: i32 = 8;
pub const REGENERATION: i32 = 9;
pub const RESISTANCE: i32 = 10;
pub const FIRE_RESISTANCE: i32 = 11;
pub const WATER_BREATHING: i32 = 12;
pub const INVISIBILITY: i32 = 13;
pub const BLINDNESS: i32 = 14;
pub const NIGHT_VISION: i32 = 15;
pub const HUNGER: i32 = 16;
pub const WEAKNESS: i32 = 17;
pub const POISON: i32 = 18;
pub const WITHER: i32 = 19;
pub const HEALTH_BOOST: i32 = 20;
pub const ABSORPTION: i32 = 21;
pub const SATURATION: i32 = 22;
pub const GLOWING: i32 = 23;
pub const LEVITATION: i32 = 24;
pub const LUCK: i32 = 25;
pub const UNLUCK: i32 = 26;
pub const SLOW_FALLING: i32 = 27;
pub const CONDUIT_POWER: i32 = 28;
pub const DOLPHINS_GRACE: i32 = 29;
pub const BAD_OMEN: i32 = 30;
pub const HERO_OF_THE_VILLAGE: i32 = 31;
pub const DARKNESS: i32 = 32;
pub const TRIAL_OMEN: i32 = 33;
pub const RAID_OMEN: i32 = 34;
pub const WIND_CHARGED: i32 = 35;
pub const WEAVING: i32 = 36;
pub const OOZING: i32 = 37;
pub const INFESTED: i32 = 38;

const fn effect(
    name: &'static str,
    category: Category,
    color: i32,
    instantaneous: bool,
    particle: i32,
    blend_ticks: i32,
    modifier: Option<(PlayerAttribute, f64, Operation)>,
) -> EffectDef {
    EffectDef { name, category, color, instantaneous, particle, blend_ticks, modifier }
}

use Category::{Beneficial, Harmful, Neutral};
use PlayerAttribute as A;

#[rustfmt::skip]
pub static MOB_EFFECTS: [EffectDef; 39] = [
    effect("speed", Beneficial, 3402751, false, ENTITY_EFFECT, 0, Some((A::MovementSpeed, 0.2_f32 as f64, Operation::AddMultipliedTotal))),
    effect("slowness", Harmful, 9154528, false, ENTITY_EFFECT, 0, Some((A::MovementSpeed, -0.15_f32 as f64, Operation::AddMultipliedTotal))),
    effect("haste", Beneficial, 14270531, false, ENTITY_EFFECT, 0, Some((A::AttackSpeed, 0.1_f32 as f64, Operation::AddMultipliedTotal))),
    effect("mining_fatigue", Harmful, 4866583, false, ENTITY_EFFECT, 0, Some((A::AttackSpeed, -0.1_f32 as f64, Operation::AddMultipliedTotal))),
    effect("strength", Beneficial, 16762624, false, ENTITY_EFFECT, 0, Some((A::AttackDamage, 3.0, Operation::AddValue))),
    effect("instant_health", Beneficial, 16262179, true, ENTITY_EFFECT, 0, None),
    effect("instant_damage", Harmful, 11101546, true, ENTITY_EFFECT, 0, None),
    effect("jump_boost", Beneficial, 16646020, false, ENTITY_EFFECT, 0, Some((A::SafeFallDistance, 1.0, Operation::AddValue))),
    effect("nausea", Harmful, 5578058, false, ENTITY_EFFECT, 0, None),
    effect("regeneration", Beneficial, 13458603, false, ENTITY_EFFECT, 0, None),
    effect("resistance", Beneficial, 9520880, false, ENTITY_EFFECT, 0, None),
    effect("fire_resistance", Beneficial, 16750848, false, ENTITY_EFFECT, 0, None),
    effect("water_breathing", Beneficial, 10017472, false, ENTITY_EFFECT, 0, None),
    effect("invisibility", Beneficial, 16185078, false, ENTITY_EFFECT, 0, None),
    effect("blindness", Harmful, 2039587, false, ENTITY_EFFECT, 0, None),
    effect("night_vision", Beneficial, 12779366, false, ENTITY_EFFECT, 0, None),
    effect("hunger", Harmful, 5797459, false, ENTITY_EFFECT, 0, None),
    effect("weakness", Harmful, 4738376, false, ENTITY_EFFECT, 0, Some((A::AttackDamage, -4.0, Operation::AddValue))),
    effect("poison", Harmful, 8889187, false, ENTITY_EFFECT, 0, None),
    effect("wither", Harmful, 7561558, false, ENTITY_EFFECT, 0, None),
    effect("health_boost", Beneficial, 16284963, false, ENTITY_EFFECT, 0, Some((A::MaxHealth, 4.0, Operation::AddValue))),
    effect("absorption", Beneficial, 2445989, false, ENTITY_EFFECT, 0, Some((A::MaxAbsorption, 4.0, Operation::AddValue))),
    effect("saturation", Beneficial, 16262179, true, ENTITY_EFFECT, 0, None),
    effect("glowing", Neutral, 9740385, false, ENTITY_EFFECT, 0, None),
    effect("levitation", Harmful, 13565951, false, ENTITY_EFFECT, 0, None),
    effect("luck", Beneficial, 5882118, false, ENTITY_EFFECT, 0, Some((A::Luck, 1.0, Operation::AddValue))),
    effect("unluck", Harmful, 12624973, false, ENTITY_EFFECT, 0, Some((A::Luck, -1.0, Operation::AddValue))),
    effect("slow_falling", Beneficial, 15978425, false, ENTITY_EFFECT, 0, None),
    effect("conduit_power", Beneficial, 1950417, false, ENTITY_EFFECT, 0, None),
    effect("dolphins_grace", Beneficial, 8954814, false, ENTITY_EFFECT, 0, None),
    effect("bad_omen", Neutral, 745784, false, ENTITY_EFFECT, 0, None),
    effect("hero_of_the_village", Beneficial, 4521796, false, ENTITY_EFFECT, 0, None),
    effect("darkness", Harmful, 2696993, false, ENTITY_EFFECT, 22, None),
    effect("trial_omen", Neutral, 1484454, false, 108, 0, None),
    effect("raid_omen", Neutral, 14565464, false, 107, 0, None),
    effect("wind_charged", Harmful, 12438015, false, 24, 0, None),
    effect("weaving", Harmful, 7891290, false, 47, 0, None),
    effect("oozing", Harmful, 10092451, false, 46, 0, None),
    effect("infested", Harmful, 9214860, false, 32, 0, None),
];

pub fn effect_def(id: i32) -> Option<&'static EffectDef> {
    MOB_EFFECTS.get(usize::try_from(id).ok()?)
}

/// The registry ID of a name with or without the `minecraft` namespace.
pub fn effect_id(key: &str) -> Option<i32> {
    let name = key.strip_prefix("minecraft:").unwrap_or(key);
    MOB_EFFECTS.iter().position(|def| def.name == name).map(|id| id as i32)
}

pub fn effect_key(id: i32) -> Option<String> {
    effect_def(id).map(|def| format!("minecraft:{}", def.name))
}

/// `MobEffectInstance.getParticleOptions`.
pub fn effect_particle(effect: &EffectInstance<i32>) -> Result<Option<Particle>> {
    let Some(def) = effect_def(*effect.effect()) else { return Ok(None) };
    let mut writer = Writer::new();
    writer.varint(def.particle);
    if def.particle == ENTITY_EFFECT {
        // Mth.floor(38.25F) for ambient effects.
        let alpha: u32 = if effect.is_ambient() { 38 } else { 255 };
        writer.i32((alpha << 24 | def.color as u32) as i32);
    }
    Particle::from_wire(&writer.into_inner()).map(Some)
}
