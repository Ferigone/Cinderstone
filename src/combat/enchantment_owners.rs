// SPDX-License-Identifier: GPL-2.0-only
//! Where Main applies each effect component of the vanilla enchantments. Fortune
//! has none: the loot tables read its level.

enum Owner {
    /// A source file and what in it applies the component.
    At(&'static str, &'static str),
    /// The open issue without which the component has nothing to act on.
    Issue(u32),
}
use Owner::{At, Issue};

const COMBAT: &str = "src/combat/enchantment_effects.rs";
const ATTRIBUTES: &str = "src/combat/attributes.rs";
const RANGED: Owner = Issue(50);
const MOBS: Owner = Issue(62);
const EXPLOSIONS: Owner = Issue(39);
const LOCATIONS: &str = "src/main_location_effects.rs";

const OWNERS: [(&str, &str, Owner); 50] = [
    ("aqua_affinity", "attributes", At(ATTRIBUTES, "\"aqua_affinity\"")),
    ("bane_of_arthropods", "damage", At(COMBAT, "\"minecraft:bane_of_arthropods\"")),
    ("bane_of_arthropods", "post_attack", MOBS),
    ("binding_curse", "prevent_armor_change", At("src/container.rs", "fn may_pickup")),
    // The attribute is set, but only an explosion reads it.
    ("blast_protection", "attributes", EXPLOSIONS),
    ("blast_protection", "damage_protection", At(COMBAT, "\"minecraft:blast_protection\"")),
    ("breach", "armor_effectiveness", At(COMBAT, "\"minecraft:breach\"")),
    ("channeling", "hit_block", RANGED),
    ("channeling", "post_attack", RANGED),
    ("density", "smash_damage_per_fallen_block", At(COMBAT, "\"minecraft:density\"")),
    ("depth_strider", "attributes", At(ATTRIBUTES, "\"depth_strider\"")),
    ("efficiency", "attributes", At(ATTRIBUTES, "\"efficiency\"")),
    ("feather_falling", "damage_protection", At(COMBAT, "\"minecraft:feather_falling\"")),
    ("fire_aspect", "post_attack", At(COMBAT, "\"minecraft:fire_aspect\"")),
    ("fire_protection", "attributes", At(ATTRIBUTES, "\"fire_protection\"")),
    ("fire_protection", "damage_protection", At(COMBAT, "\"minecraft:fire_protection\"")),
    ("flame", "projectile_spawned", RANGED),
    ("frost_walker", "damage_immunity", At(COMBAT, "\"minecraft:frost_walker\"")),
    ("frost_walker", "location_changed", At(LOCATIONS, "fn freeze_discs_locked")),
    ("impaling", "damage", At(COMBAT, "\"minecraft:impaling\"")),
    ("infinity", "ammo_use", RANGED),
    ("knockback", "knockback", At(COMBAT, "\"minecraft:knockback\"")),
    ("looting", "equipment_drops", MOBS),
    ("loyalty", "trident_return_acceleration", RANGED),
    ("luck_of_the_sea", "fishing_luck_bonus", RANGED),
    ("lure", "fishing_time_reduction", RANGED),
    ("mending", "repair_with_xp", At("src/container.rs", "\"minecraft:mending\"")),
    ("multishot", "projectile_count", RANGED),
    ("multishot", "projectile_spread", RANGED),
    ("piercing", "projectile_piercing", RANGED),
    ("power", "damage", RANGED),
    ("projectile_protection", "damage_protection", At(COMBAT, "\"minecraft:projectile_protection\"")),
    ("protection", "damage_protection", At(COMBAT, "\"minecraft:protection\"")),
    ("punch", "knockback", RANGED),
    ("quick_charge", "crossbow_charge_time", RANGED),
    ("quick_charge", "crossbow_charging_sounds", RANGED),
    ("respiration", "attributes", At(ATTRIBUTES, "\"respiration\"")),
    ("riptide", "trident_sound", RANGED),
    ("riptide", "trident_spin_attack_strength", RANGED),
    ("sharpness", "damage", At(COMBAT, "\"minecraft:sharpness\"")),
    ("silk_touch", "block_experience", At("src/main_block_break.rs", "\"minecraft:silk_touch\"")),
    ("smite", "damage", At(COMBAT, "\"minecraft:smite\"")),
    ("soul_speed", "location_changed", At(LOCATIONS, "fn soul_speed_level")),
    ("soul_speed", "tick", At(LOCATIONS, "fn tick_location_effects")),
    ("sweeping_edge", "attributes", At(ATTRIBUTES, "\"sweeping_edge\"")),
    ("swift_sneak", "attributes", At(ATTRIBUTES, "\"swift_sneak\"")),
    ("thorns", "post_attack", At(COMBAT, "\"minecraft:thorns\"")),
    ("unbreaking", "item_damage", At("src/blocks/breaking/harvest.rs", "\"minecraft:unbreaking\"")),
    ("vanishing_curse", "prevent_equipment_drop", At(COMBAT, "\"minecraft:vanishing_curse\"")),
    ("wind_burst", "post_attack", EXPLOSIONS),
];

#[test]
fn every_vanilla_effect_component_has_an_owner_or_an_issue() {
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("../../fixtures/melee-enchantment-vectors.json")).unwrap();
    let vanilla = vectors["effects"][0]["out"].as_object().unwrap();
    assert_eq!(vanilla.len(), 42);
    let mut pairs = Vec::new();
    for (enchantment, components) in vanilla {
        for component in components.as_array().unwrap() {
            pairs.push((enchantment.as_str(), component.as_str().unwrap()));
        }
    }
    pairs.sort();
    let listed = OWNERS.iter()
        .map(|(enchantment, component, _)| (format!("minecraft:{enchantment}"), format!("minecraft:{component}")))
        .collect::<Vec<_>>();
    assert_eq!(listed.iter().map(|(one, other)| (one.as_str(), other.as_str())).collect::<Vec<_>>(), pairs);

    for (enchantment, component, owner) in &OWNERS {
        match owner {
            At(file, code) => {
                let source = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap();
                assert!(source.contains(code), "{enchantment} {component}: {file} has no {code}");
            }
            Issue(number) => assert!(*number > 0),
        }
    }
}
