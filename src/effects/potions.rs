// SPDX-License-Identifier: GPL-2.0-only
//! `Potions`: the 46 potions of Minecraft Java 1.21, by registry ID. The
//! brewing recipes between them are in `workstations::potion_brewing_vanilla`.

use super::{instance::EffectInstance, mob_effects::*};

#[derive(Debug)]
pub struct PotionDef {
    pub key: &'static str,
    /// The name shared by the long and strong variants.
    pub name: &'static str,
    /// (effect, duration, amplifier)
    pub effects: &'static [(i32, i32, i32)],
}

#[rustfmt::skip]
pub static POTIONS: [PotionDef; 46] = [
    PotionDef { key: "minecraft:water", name: "water", effects: &[] },
    PotionDef { key: "minecraft:mundane", name: "mundane", effects: &[] },
    PotionDef { key: "minecraft:thick", name: "thick", effects: &[] },
    PotionDef { key: "minecraft:awkward", name: "awkward", effects: &[] },
    PotionDef { key: "minecraft:night_vision", name: "night_vision", effects: &[(NIGHT_VISION, 3600, 0)] },
    PotionDef { key: "minecraft:long_night_vision", name: "night_vision", effects: &[(NIGHT_VISION, 9600, 0)] },
    PotionDef { key: "minecraft:invisibility", name: "invisibility", effects: &[(INVISIBILITY, 3600, 0)] },
    PotionDef { key: "minecraft:long_invisibility", name: "invisibility", effects: &[(INVISIBILITY, 9600, 0)] },
    PotionDef { key: "minecraft:leaping", name: "leaping", effects: &[(JUMP_BOOST, 3600, 0)] },
    PotionDef { key: "minecraft:long_leaping", name: "leaping", effects: &[(JUMP_BOOST, 9600, 0)] },
    PotionDef { key: "minecraft:strong_leaping", name: "leaping", effects: &[(JUMP_BOOST, 1800, 1)] },
    PotionDef { key: "minecraft:fire_resistance", name: "fire_resistance", effects: &[(FIRE_RESISTANCE, 3600, 0)] },
    PotionDef { key: "minecraft:long_fire_resistance", name: "fire_resistance", effects: &[(FIRE_RESISTANCE, 9600, 0)] },
    PotionDef { key: "minecraft:swiftness", name: "swiftness", effects: &[(SPEED, 3600, 0)] },
    PotionDef { key: "minecraft:long_swiftness", name: "swiftness", effects: &[(SPEED, 9600, 0)] },
    PotionDef { key: "minecraft:strong_swiftness", name: "swiftness", effects: &[(SPEED, 1800, 1)] },
    PotionDef { key: "minecraft:slowness", name: "slowness", effects: &[(SLOWNESS, 1800, 0)] },
    PotionDef { key: "minecraft:long_slowness", name: "slowness", effects: &[(SLOWNESS, 4800, 0)] },
    PotionDef { key: "minecraft:strong_slowness", name: "slowness", effects: &[(SLOWNESS, 400, 3)] },
    PotionDef { key: "minecraft:turtle_master", name: "turtle_master", effects: &[(SLOWNESS, 400, 3), (RESISTANCE, 400, 2)] },
    PotionDef { key: "minecraft:long_turtle_master", name: "turtle_master", effects: &[(SLOWNESS, 800, 3), (RESISTANCE, 800, 2)] },
    PotionDef { key: "minecraft:strong_turtle_master", name: "turtle_master", effects: &[(SLOWNESS, 400, 5), (RESISTANCE, 400, 3)] },
    PotionDef { key: "minecraft:water_breathing", name: "water_breathing", effects: &[(WATER_BREATHING, 3600, 0)] },
    PotionDef { key: "minecraft:long_water_breathing", name: "water_breathing", effects: &[(WATER_BREATHING, 9600, 0)] },
    PotionDef { key: "minecraft:healing", name: "healing", effects: &[(INSTANT_HEALTH, 1, 0)] },
    PotionDef { key: "minecraft:strong_healing", name: "healing", effects: &[(INSTANT_HEALTH, 1, 1)] },
    PotionDef { key: "minecraft:harming", name: "harming", effects: &[(INSTANT_DAMAGE, 1, 0)] },
    PotionDef { key: "minecraft:strong_harming", name: "harming", effects: &[(INSTANT_DAMAGE, 1, 1)] },
    PotionDef { key: "minecraft:poison", name: "poison", effects: &[(POISON, 900, 0)] },
    PotionDef { key: "minecraft:long_poison", name: "poison", effects: &[(POISON, 1800, 0)] },
    PotionDef { key: "minecraft:strong_poison", name: "poison", effects: &[(POISON, 432, 1)] },
    PotionDef { key: "minecraft:regeneration", name: "regeneration", effects: &[(REGENERATION, 900, 0)] },
    PotionDef { key: "minecraft:long_regeneration", name: "regeneration", effects: &[(REGENERATION, 1800, 0)] },
    PotionDef { key: "minecraft:strong_regeneration", name: "regeneration", effects: &[(REGENERATION, 450, 1)] },
    PotionDef { key: "minecraft:strength", name: "strength", effects: &[(STRENGTH, 3600, 0)] },
    PotionDef { key: "minecraft:long_strength", name: "strength", effects: &[(STRENGTH, 9600, 0)] },
    PotionDef { key: "minecraft:strong_strength", name: "strength", effects: &[(STRENGTH, 1800, 1)] },
    PotionDef { key: "minecraft:weakness", name: "weakness", effects: &[(WEAKNESS, 1800, 0)] },
    PotionDef { key: "minecraft:long_weakness", name: "weakness", effects: &[(WEAKNESS, 4800, 0)] },
    PotionDef { key: "minecraft:luck", name: "luck", effects: &[(LUCK, 6000, 0)] },
    PotionDef { key: "minecraft:slow_falling", name: "slow_falling", effects: &[(SLOW_FALLING, 1800, 0)] },
    PotionDef { key: "minecraft:long_slow_falling", name: "slow_falling", effects: &[(SLOW_FALLING, 4800, 0)] },
    PotionDef { key: "minecraft:wind_charged", name: "wind_charged", effects: &[(WIND_CHARGED, 3600, 0)] },
    PotionDef { key: "minecraft:weaving", name: "weaving", effects: &[(WEAVING, 3600, 0)] },
    PotionDef { key: "minecraft:oozing", name: "oozing", effects: &[(OOZING, 3600, 0)] },
    PotionDef { key: "minecraft:infested", name: "infested", effects: &[(INFESTED, 3600, 0)] },
];

impl PotionDef {
    pub fn instances(&self) -> impl Iterator<Item = EffectInstance<i32>> {
        self.effects.iter().map(|&(effect, duration, amplifier)| EffectInstance::new(effect, duration, amplifier))
    }
}

pub fn potion_id(key: &str) -> Option<i32> {
    let name = key.strip_prefix("minecraft:").unwrap_or(key);
    POTIONS.iter().position(|potion| potion.key.strip_prefix("minecraft:") == Some(name)).map(|id| id as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workstations::potion_brewing_vanilla::VANILLA_POTION_KEYS;

    #[test]
    fn names_follow_the_captured_registries() {
        let keys: Vec<_> = POTIONS.iter().map(|potion| potion.key).collect();
        assert_eq!(keys, VANILLA_POTION_KEYS);
        let fixture = include_str!("../../fixtures/connection-mob-effects-1.21.json");
        let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
        let captured = fixture["entries"].as_array().unwrap();
        assert_eq!(captured.len(), MOB_EFFECTS.len());
        for (id, entry) in captured.iter().enumerate() {
            assert_eq!(effect_key(id as i32).as_deref(), entry["name"].as_str());
        }
    }
}
