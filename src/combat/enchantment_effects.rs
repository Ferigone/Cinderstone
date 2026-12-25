// SPDX-License-Identifier: GPL-2.0-only
//! Combat effects of the vanilla enchantments (`Enchantments.bootstrap`) as
//! `EnchantmentHelper` applies them for a player victim or a melee attacker.
//!
//! Java visits the enchantments of a stack in hash map order; the additions here
//! commute for vanilla values. Effects conditioned on an arrow as the direct
//! attacker (power, punch) are out of scope: these functions are for melee hits.

use super::attributes::{enchantment_applies, linear};
use super::damage_types::DamageTypeFacts;
use crate::equipment::{EquipmentSlot, PlayerEquipment};
use crate::inventory::ItemStack;
use crate::loot::{
    enchant::item_enchantments,
    facts::{facts, Kind},
};
use anyhow::Result;

/// Fold the `AddValue` effects of a stack into `value`
/// (`EnchantmentHelper.runIterationOnItem`). `effect` returns the amount one
/// enchantment adds at a level, or `None` when it has no matching effect.
fn add_values(
    stack: &ItemStack,
    value: f32,
    effect: impl Fn(&str, i32) -> Option<f32>,
) -> Result<f32> {
    Ok(item_enchantments(stack, false)?
        .iter()
        .filter_map(|(name, level)| effect(name, *level))
        .fold(value, |value, amount| value + amount))
}

/// `EnchantmentHelper.getDamageProtection` over all equipment slots. The caller
/// skips it for `#bypasses_enchantments` and clamps the result to 0..=20, as
/// `getDamageAfterMagicAbsorb` and `CombatRules` do.
pub fn damage_protection(equipment: &PlayerEquipment, damage: &DamageTypeFacts) -> Result<f32> {
    let mut protection = 0.0;
    if damage.is("minecraft:bypasses_invulnerability") {
        return Ok(protection);
    }
    for slot in EquipmentSlot::ALL {
        protection = add_values(equipment.get(slot), protection, |name, level| {
            let (per_level, tag) = match name {
                "minecraft:protection" => (1.0, None),
                "minecraft:fire_protection" => (2.0, Some("minecraft:is_fire")),
                "minecraft:feather_falling" => (3.0, Some("minecraft:is_fall")),
                "minecraft:blast_protection" => (2.0, Some("minecraft:is_explosion")),
                "minecraft:projectile_protection" => (2.0, Some("minecraft:is_projectile")),
                _ => return None,
            };
            (enchantment_applies(name, slot) && tag.is_none_or(|tag| damage.is(tag)))
                .then(|| linear(per_level, per_level, level))
        })?;
    }
    Ok(protection)
}

/// `EnchantmentHelper.modifyDamage` for a melee hit on an entity of
/// `victim_type` (`minecraft:zombie`). Density is not a damage effect: see
/// `smash_damage_per_block`.
pub fn attack_damage(weapon: &ItemStack, victim_type: &str, damage: f32) -> Result<f32> {
    let victim_is = |tag: &str| {
        facts()
            .tag(Kind::EntityType, tag)
            .is_some_and(|members| members.iter().any(|member| member == victim_type))
    };
    add_values(weapon, damage, |name, level| {
        let tag = match name {
            "minecraft:sharpness" => return Some(linear(1.0, 0.5, level)),
            "minecraft:smite" => "minecraft:sensitive_to_smite",
            "minecraft:bane_of_arthropods" => "minecraft:sensitive_to_bane_of_arthropods",
            "minecraft:impaling" => "minecraft:sensitive_to_impaling",
            _ => return None,
        };
        victim_is(tag).then(|| linear(2.5, 2.5, level))
    })
}

/// `EnchantmentHelper.modifyFallBasedDamage`: what one fallen block adds to the
/// smash of a mace.
pub fn smash_damage_per_block(weapon: &ItemStack, damage: f32) -> Result<f32> {
    add_values(weapon, damage, |name, level| {
        (name == "minecraft:density").then(|| linear(0.5, 0.5, level))
    })
}

/// `MaceItem.getAttackDamageBonus` for an attacker who falls far enough to smash.
pub fn mace_damage_bonus(weapon: &ItemStack, fall_distance: f32) -> Result<f32> {
    let bonus = if fall_distance <= 3.0 {
        4.0 * fall_distance
    } else if fall_distance <= 8.0 {
        12.0 + 2.0 * (fall_distance - 3.0)
    } else {
        22.0 + fall_distance - 8.0
    };
    Ok(bonus + smash_damage_per_block(weapon, 0.0)? * fall_distance)
}

/// `EnchantmentHelper.modifyKnockback` for a melee hit.
pub fn attack_knockback(weapon: &ItemStack, knockback: f32) -> Result<f32> {
    add_values(weapon, knockback, |name, level| {
        (name == "minecraft:knockback").then(|| linear(1.0, 1.0, level))
    })
}

/// `EnchantmentHelper.modifyArmorEffectiveness`: the absorbed fraction after
/// breach. `CombatRules.getDamageAfterAbsorb` clamps the result to 0..=1.
pub fn armor_effectiveness(weapon: &ItemStack, effectiveness: f32) -> Result<f32> {
    add_values(weapon, effectiveness, |name, level| {
        (name == "minecraft:breach").then(|| linear(-0.15, -0.15, level))
    })
}

/// Seconds that the fire aspect `Ignite` effect passes to `igniteForSeconds` for
/// a direct hit with the main hand; zero without the enchantment.
pub fn fire_aspect_seconds(weapon: &ItemStack) -> Result<f32> {
    add_values(weapon, 0.0, |name, level| {
        (name == "minecraft:fire_aspect").then(|| linear(4.0, 4.0, level))
    })
}

/// The chance that thorns on a stack in `slot` answers a hit, or `None` without
/// the enchantment. It counts in every slot, also in a hand.
pub fn thorns_chance(stack: &ItemStack, slot: EquipmentSlot) -> Result<Option<f32>> {
    Ok(item_enchantments(stack, false)?
        .iter()
        .find(|(name, _)| name == "minecraft:thorns" && enchantment_applies(name, slot))
        .map(|(_, level)| linear(0.15, 0.15, *level)))
}
/// The bounds of the damage that thorns deals, and how much it wears its item.
pub const THORNS_DAMAGE: (f32, f32) = (1.0, 5.0);
pub const THORNS_WEAR: i32 = 2;

/// `EnchantmentHelper.isImmuneToDamage`: frost walker boots on a hot block.
pub fn immune_to_damage(equipment: &PlayerEquipment, damage: &DamageTypeFacts) -> Result<bool> {
    if !damage.is("minecraft:burn_from_stepping") || damage.is("minecraft:bypasses_invulnerability") {
        return Ok(false);
    }
    for slot in EquipmentSlot::ALL {
        let worn = item_enchantments(equipment.get(slot), false)?;
        if worn.iter().any(|(name, _)| name == "minecraft:frost_walker" && enchantment_applies(name, slot)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `EnchantmentHelper.has(stack, PREVENT_EQUIPMENT_DROP)`.
pub fn has_vanishing_curse(stack: &ItemStack) -> Result<bool> {
    Ok(item_enchantments(stack, false)?
        .iter()
        .any(|(name, _)| name == "minecraft:vanishing_curse"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::damage_types::damage_type;
    use crate::loot::enchant::{enchant, new_stack};

    fn stack(item: &str, enchantments: &[(&str, i32)]) -> ItemStack {
        let mut stack = new_stack(item).unwrap();
        for (name, level) in enchantments {
            enchant(&mut stack, &format!("minecraft:{name}"), *level).unwrap();
        }
        stack
    }

    fn protection(equipment: &PlayerEquipment, damage: &str) -> f32 {
        damage_protection(equipment, damage_type(&format!("minecraft:{damage}")).unwrap()).unwrap()
    }

    fn vectors() -> serde_json::Value {
        serde_json::from_str(include_str!("../../fixtures/melee-enchantment-vectors.json")).unwrap()
    }
    /// `["iron_sword", {"sharpness": 5}]`
    fn wire(value: &serde_json::Value) -> ItemStack {
        let mut stack = new_stack(&format!("minecraft:{}", value[0].as_str().unwrap())).unwrap();
        for (name, level) in value[1].as_object().unwrap() {
            enchant(&mut stack, &format!("minecraft:{name}"), level.as_i64().unwrap() as i32).unwrap();
        }
        stack
    }
    fn bits(value: f32) -> serde_json::Value {
        (value.to_bits() as i32).into()
    }

    #[test]
    fn protection_adds_up_like_the_original() {
        for row in vectors()["protection"].as_array().unwrap() {
            let mut worn = PlayerEquipment::default();
            for (name, value) in row["in"]["equipment"].as_object().unwrap() {
                let slot = ["mainhand", "offhand", "feet", "legs", "chest", "head"].iter().position(|slot| slot == name).unwrap();
                worn.set(EquipmentSlot::ALL[slot], wire(value));
            }
            let expected = row["out"].as_array().unwrap();
            assert_eq!(expected.len(), 47);
            for entry in expected {
                let damage = damage_type(entry[0].as_str().unwrap()).unwrap();
                let actual = serde_json::json!([damage.name, bits(damage_protection(&worn, damage).unwrap()), immune_to_damage(&worn, damage).unwrap()]);
                assert_eq!(&actual, entry, "{}", row["in"]);
            }
        }
    }

    #[test]
    fn weapon_values_add_up_like_the_original() {
        for row in vectors()["weapon"].as_array().unwrap() {
            let input = &row["in"];
            let weapon = wire(&input["weapon"]);
            for (victim, expected) in input["victims"].as_array().unwrap().iter().zip(row["out"].as_array().unwrap()) {
                let bonus = input["falls"].as_array().unwrap().iter().map(|fall| {
                    let fall = fall.as_f64().unwrap() as f32;
                    bits(if fall > 1.5 { mace_damage_bonus(&weapon, fall).unwrap() } else { 0.0 })
                }).collect::<Vec<_>>();
                let actual = serde_json::json!([
                    bits(attack_damage(&weapon, victim.as_str().unwrap(), 6.0).unwrap()),
                    bits(smash_damage_per_block(&weapon, 0.0).unwrap()),
                    bits(attack_knockback(&weapon, 0.3).unwrap()),
                    bits(armor_effectiveness(&weapon, 0.7).unwrap()),
                    bonus,
                ]);
                assert_eq!(&actual, expected, "{} {victim}", input["weapon"]);
            }
        }
    }

    #[test]
    fn protection_depends_on_the_damage_type_tags() {
        let mut worn = PlayerEquipment::default();
        assert_eq!(protection(&worn, "fall"), 0.0);
        worn.set(EquipmentSlot::Chest, stack("minecraft:iron_chestplate", &[("protection", 4)]));
        worn.set(EquipmentSlot::Legs, stack("minecraft:iron_leggings", &[("fire_protection", 3)]));
        worn.set(EquipmentSlot::Head, stack("minecraft:iron_helmet", &[("blast_protection", 2)]));
        worn.set(
            EquipmentSlot::Feet,
            stack("minecraft:iron_boots", &[("feather_falling", 4), ("projectile_protection", 1)]),
        );
        assert_eq!(protection(&worn, "player_attack"), 4.0);
        assert_eq!(protection(&worn, "lava"), 4.0 + 6.0);
        assert_eq!(protection(&worn, "fall"), 4.0 + 12.0);
        assert_eq!(protection(&worn, "stalagmite"), 4.0 + 12.0);
        assert_eq!(protection(&worn, "explosion"), 4.0 + 4.0);
        assert_eq!(protection(&worn, "arrow"), 4.0 + 2.0);
        // Fireballs are fire and projectile damage.
        assert_eq!(protection(&worn, "fireball"), 4.0 + 6.0 + 2.0);
        // Not clamped here; starvation has no enchantment bypass tag in vanilla.
        assert_eq!(protection(&worn, "starve"), 4.0);
        assert_eq!(protection(&worn, "out_of_world"), 0.0);
        assert_eq!(protection(&worn, "generic_kill"), 0.0);
    }

    #[test]
    fn protection_only_counts_in_armor_slots() {
        let mut held = PlayerEquipment::default();
        held.set(EquipmentSlot::MainHand, stack("minecraft:iron_boots", &[("protection", 4)]));
        assert_eq!(protection(&held, "fall"), 0.0);
        // The slot group is ARMOR, so feather falling also counts on a helmet.
        held.set(EquipmentSlot::Head, stack("minecraft:iron_helmet", &[("feather_falling", 1)]));
        assert_eq!(protection(&held, "fall"), 3.0);
    }

    #[test]
    fn weapon_damage_depends_on_the_victim_type() {
        let hit = |name: &str, level: i32, victim: &str| {
            attack_damage(&stack("minecraft:iron_sword", &[(name, level)]), victim, 6.0).unwrap()
        };
        assert_eq!(hit("sharpness", 1, "minecraft:player"), 7.0);
        assert_eq!(hit("sharpness", 5, "minecraft:player"), 9.0);
        assert_eq!(hit("smite", 5, "minecraft:zombie"), 18.5);
        assert_eq!(hit("smite", 5, "minecraft:player"), 6.0);
        assert_eq!(hit("bane_of_arthropods", 2, "minecraft:spider"), 11.0);
        assert_eq!(hit("bane_of_arthropods", 2, "minecraft:zombie"), 6.0);
        assert_eq!(hit("impaling", 3, "minecraft:dolphin"), 13.5);
        // Drowned are not in the impaling tag of 1.21.
        assert_eq!(hit("impaling", 3, "minecraft:drowned"), 6.0);
        // Density is fall based and power needs an arrow.
        assert_eq!(hit("density", 5, "minecraft:player"), 6.0);
        assert_eq!(hit("power", 5, "minecraft:player"), 6.0);
        assert_eq!(attack_damage(&ItemStack::empty(), "minecraft:player", 1.0).unwrap(), 1.0);
    }

    #[test]
    fn knockback_breach_and_fire_aspect() {
        let sword = stack("minecraft:iron_sword", &[("knockback", 2), ("fire_aspect", 2)]);
        assert_eq!(attack_knockback(&sword, 1.0).unwrap(), 3.0);
        assert_eq!(fire_aspect_seconds(&sword).unwrap(), 8.0);
        assert_eq!(armor_effectiveness(&sword, 0.5).unwrap(), 0.5);
        let mace = stack("minecraft:mace", &[("breach", 4), ("punch", 2)]);
        assert_eq!(armor_effectiveness(&mace, 0.8).unwrap(), 0.8 + (-0.15 + -0.15 * 3.0));
        assert!(armor_effectiveness(&mace, 0.2).unwrap() < 0.0);
        assert_eq!(attack_knockback(&mace, 0.0).unwrap(), 0.0);
        assert_eq!(fire_aspect_seconds(&mace).unwrap(), 0.0);
    }

    #[test]
    fn a_mace_adds_less_for_every_further_block() {
        let bonus = |level: i32, blocks: f32| {
            let enchantments = [("density", level)];
            mace_damage_bonus(&stack("minecraft:mace", &enchantments[..(level > 0) as usize]), blocks).unwrap()
        };
        assert_eq!([2.0, 3.0, 5.0, 8.0, 20.0].map(|blocks| bonus(0, blocks)), [8.0, 12.0, 16.0, 22.0, 34.0]);
        assert_eq!(bonus(1, 2.0), 8.0 + 0.5 * 2.0);
        assert_eq!(bonus(5, 20.0), 34.0 + 2.5 * 20.0);
    }

    #[test]
    fn thorns_answers_from_every_slot() {
        let worn = stack("minecraft:iron_chestplate", &[("thorns", 3)]);
        for slot in EquipmentSlot::ALL {
            assert_eq!(thorns_chance(&worn, slot).unwrap(), Some(0.15 + 0.15 * 2.0));
        }
        let plain = stack("minecraft:iron_chestplate", &[("protection", 3)]);
        assert_eq!(thorns_chance(&plain, EquipmentSlot::Chest).unwrap(), None);
    }

    #[test]
    fn frost_walker_boots_ignore_hot_blocks_only() {
        let boots = stack("minecraft:iron_boots", &[("frost_walker", 1)]);
        let immune = |slot, kind: &str| {
            let mut equipment = PlayerEquipment::default();
            equipment.set(slot, boots.clone());
            immune_to_damage(&equipment, damage_type(&format!("minecraft:{kind}")).unwrap()).unwrap()
        };
        assert!(immune(EquipmentSlot::Feet, "hot_floor") && immune(EquipmentSlot::Feet, "campfire"));
        assert!(!immune(EquipmentSlot::Feet, "lava") && !immune(EquipmentSlot::Feet, "generic_kill"));
        assert!(!immune(EquipmentSlot::MainHand, "hot_floor"));
    }

    #[test]
    fn vanishing_curse_ignores_stored_enchantments() {
        assert!(has_vanishing_curse(&stack("minecraft:stick", &[("vanishing_curse", 1)])).unwrap());
        assert!(!has_vanishing_curse(&stack("minecraft:stick", &[("binding_curse", 1)])).unwrap());
        assert!(!has_vanishing_curse(&ItemStack::empty()).unwrap());
        let book = stack("minecraft:enchanted_book", &[("vanishing_curse", 1)]);
        assert!(!has_vanishing_curse(&book).unwrap());
    }
}
