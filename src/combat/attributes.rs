// SPDX-License-Identifier: GPL-2.0-only
//! Combat attributes of an effect-free player, computed from its equipment.
//!
//! `LivingEntity.collectEquipmentChanges` installs the modifiers of every worn
//! stack as transient modifiers on the player's attribute instances. This is
//! the stateless form of that: a fresh instance with the base value of
//! `Player.createAttributes` receives the modifiers of all slots in slot order.
//! Modifiers from status effects, sprinting and `/attribute` are not known here.

use crate::effects::{
    attribute_instance::{
        resource_location_java_hash, AttributeDefinition, AttributeInstance, DirtyListener,
        Modifier, Operation, ResourceLocationKey,
    },
    definitions::{AttributeSpec, BUILTIN_ATTRIBUTE_SPECS},
};
use crate::equipment::{EquipmentSlot, PlayerEquipment};
use crate::inventory::ItemStack;
use crate::loot::{
    enchant::item_enchantments,
    facts::{canonical, facts, slot_group_contains},
    function::SLOT_GROUPS,
    host::EquipmentSlot as LootSlot,
    predicate::stack_item_id,
};
use crate::protocol::Reader;
use anyhow::{anyhow, Context, Result};
use std::{convert::Infallible, sync::Arc};

const ATTRIBUTE_MODIFIERS: i32 = 12;

/// The attributes that `Player.hurt` and `Player.attack` read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerAttribute {
    Armor,
    ArmorToughness,
    AttackDamage,
    AttackKnockback,
    AttackSpeed,
    KnockbackResistance,
    SweepingDamageRatio,
    BurningTime,
}

impl PlayerAttribute {
    fn name(self) -> &'static str {
        match self {
            Self::Armor => "minecraft:generic.armor",
            Self::ArmorToughness => "minecraft:generic.armor_toughness",
            Self::AttackDamage => "minecraft:generic.attack_damage",
            Self::AttackKnockback => "minecraft:generic.attack_knockback",
            Self::AttackSpeed => "minecraft:generic.attack_speed",
            Self::KnockbackResistance => "minecraft:generic.knockback_resistance",
            Self::SweepingDamageRatio => "minecraft:player.sweeping_damage_ratio",
            Self::BurningTime => "minecraft:generic.burning_time",
        }
    }

    /// `Player.createAttributes`: only attack damage differs from the default.
    fn base_value(self, spec: &AttributeSpec) -> f64 {
        match self {
            Self::AttackDamage => 1.0,
            _ => spec.default_value,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Key(String);

impl ResourceLocationKey for Key {
    fn java_hash_code(&self) -> i32 {
        let (namespace, path) = self.0.split_once(':').unwrap_or(("minecraft", &self.0));
        resource_location_java_hash(namespace, path)
    }
}

/// `RangedAttribute`.
struct Definition(&'static AttributeSpec);

impl AttributeDefinition for Definition {
    type Key = str;
    fn key(&self) -> &str {
        self.0.name
    }
    fn default_value(&self) -> f64 {
        self.0.default_value
    }
    fn sanitize_value(&self, value: f64) -> f64 {
        if value.is_nan() {
            self.0.min_value
        } else {
            value.clamp(self.0.min_value, self.0.max_value)
        }
    }
}

struct Listener;

impl DirtyListener<Definition, Key> for Listener {
    type Error = Infallible;
    fn on_dirty(&mut self, _: &mut AttributeInstance<Definition, Key>) -> Result<(), Infallible> {
        Ok(())
    }
}

/// `LivingEntity.getAttributeValue` of a player without effects that wears and
/// holds `equipment`.
pub fn player_attribute(equipment: &PlayerEquipment, attribute: PlayerAttribute) -> Result<f64> {
    let id = BUILTIN_ATTRIBUTE_SPECS
        .iter()
        .position(|spec| spec.name == attribute.name())
        .context("attribute is not registered")?;
    let spec = &BUILTIN_ATTRIBUTE_SPECS[id];
    let mut instance = AttributeInstance::new(Arc::new(Definition(spec)));
    let Ok(()) = instance.set_base_value(attribute.base_value(spec), &mut Listener);
    for slot in EquipmentSlot::ALL {
        for modifier in stack_modifiers(equipment.get(slot), slot, id as i32, attribute)? {
            let Ok(_) = instance.remove_modifier_by_id(modifier.id(), &mut Listener);
            instance
                .add_transient_modifier(Arc::new(modifier), &mut Listener)
                .map_err(|_| anyhow!("modifier is already applied"))?;
        }
    }
    Ok(instance.value())
}

/// `ItemStack.forEachModifier(EquipmentSlot, ..)` for one attribute.
fn stack_modifiers(
    stack: &ItemStack,
    slot: EquipmentSlot,
    attribute_id: i32,
    attribute: PlayerAttribute,
) -> Result<Vec<Modifier<Key>>> {
    let mut modifiers = Vec::new();
    if stack.is_empty() {
        return Ok(modifiers);
    }
    let mut own_entries = 0;
    if let Some(bytes) = stack.effective_component_bytes(ATTRIBUTE_MODIFIERS) {
        let mut reader = Reader::new(bytes);
        own_entries = reader.varint()?;
        for _ in 0..own_entries {
            let kind = reader.varint()?;
            let id = Key(canonical(&reader.string(32767)?));
            let amount = reader.f64()?;
            // Both `ByIdMap`s use the ZERO strategy for unknown IDs.
            let operation = match reader.varint()? {
                1 => Operation::AddMultipliedBase,
                2 => Operation::AddMultipliedTotal,
                _ => Operation::AddValue,
            };
            let group = usize::try_from(reader.varint()?)
                .ok()
                .and_then(|index| SLOT_GROUPS.get(index))
                .unwrap_or(&SLOT_GROUPS[0]);
            if kind == attribute_id && slot_group_contains(group, loot_slot(slot)) {
                modifiers.push(Modifier::new(id, amount, operation));
            }
        }
    }
    // An absent or empty component falls back to `Item.getDefaultAttributeModifiers`.
    if own_entries <= 0 {
        modifiers.extend(default_armor_modifier(&stack_item_id(stack), slot, attribute));
    }
    for (enchantment, level) in item_enchantments(stack, false)? {
        if !enchantment_applies(&enchantment, slot) {
            continue;
        }
        let Some((id, amount, operation)) = enchantment_modifier(&enchantment, level, attribute)
        else {
            continue;
        };
        let id = Key(format!("minecraft:enchantment.{id}/{}", slot_name(slot)));
        modifiers.push(Modifier::new(id, f64::from(amount), operation));
    }
    Ok(modifiers)
}

/// `EnchantmentEffectComponents.ATTRIBUTES` entries of the vanilla enchantments
/// that touch a `PlayerAttribute`: (ID suffix, amount, operation).
fn enchantment_modifier(
    enchantment: &str,
    level: i32,
    attribute: PlayerAttribute,
) -> Option<(&'static str, f32, Operation)> {
    match (enchantment, attribute) {
        ("minecraft:fire_protection", PlayerAttribute::BurningTime) => {
            Some(("fire_protection", linear(-0.15, -0.15, level), Operation::AddMultipliedBase))
        }
        ("minecraft:sweeping_edge", PlayerAttribute::SweepingDamageRatio) => {
            let denominator = linear(2.0, 1.0, level);
            let ratio =
                if denominator == 0.0 { 0.0 } else { linear(1.0, 1.0, level) / denominator };
            Some(("sweeping_edge", ratio, Operation::AddValue))
        }
        _ => None,
    }
}

/// `ArmorItem.getDefaultAttributeModifiers`. The defaults are not part of the
/// component prototype, whose modifier list is empty for armor. Animal armor
/// only applies to the body slot, which a player does not have.
fn default_armor_modifier(
    item: &str,
    slot: EquipmentSlot,
    attribute: PlayerAttribute,
) -> Option<Modifier<Key>> {
    let (material, kind) = item.strip_prefix("minecraft:")?.rsplit_once('_')?;
    let piece = match (kind, slot) {
        ("boots", EquipmentSlot::Feet) => 0,
        ("leggings", EquipmentSlot::Legs) => 1,
        ("chestplate", EquipmentSlot::Chest) => 2,
        ("helmet", EquipmentSlot::Head) => 3,
        _ => return None,
    };
    // `ArmorMaterials`: defense per piece, toughness, knockback resistance.
    let (defense, toughness, knockback_resistance) = match material {
        "leather" => ([1, 2, 3, 1], 0.0_f32, 0.0_f32),
        "chainmail" => ([1, 4, 5, 2], 0.0, 0.0),
        "iron" | "turtle" => ([2, 5, 6, 2], 0.0, 0.0),
        "golden" => ([1, 3, 5, 2], 0.0, 0.0),
        "diamond" => ([3, 6, 8, 3], 2.0, 0.0),
        "netherite" => ([3, 6, 8, 3], 3.0, 0.1),
        _ => return None,
    };
    let amount = match attribute {
        PlayerAttribute::Armor => f64::from(defense[piece]),
        PlayerAttribute::ArmorToughness => f64::from(toughness),
        PlayerAttribute::KnockbackResistance if knockback_resistance > 0.0 => {
            f64::from(knockback_resistance)
        }
        _ => return None,
    };
    Some(Modifier::new(Key(format!("minecraft:armor.{kind}")), amount, Operation::AddValue))
}

/// `LevelBasedValue.Linear.calculate`.
pub(super) fn linear(base: f32, per_level_above_first: f32, level: i32) -> f32 {
    base + per_level_above_first * level.wrapping_sub(1) as f32
}

/// `Enchantment.matchingSlot(EquipmentSlot)`.
pub(super) fn enchantment_applies(enchantment: &str, slot: EquipmentSlot) -> bool {
    facts()
        .enchantment(enchantment)
        .is_some_and(|definition| definition.matches_slot(loot_slot(slot)))
}

fn loot_slot(slot: EquipmentSlot) -> LootSlot {
    LootSlot::ALL[slot as usize]
}

/// `EquipmentSlot.getSerializedName`.
fn slot_name(slot: EquipmentSlot) -> &'static str {
    match slot {
        EquipmentSlot::MainHand => "mainhand",
        EquipmentSlot::OffHand => "offhand",
        EquipmentSlot::Feet => "feet",
        EquipmentSlot::Legs => "legs",
        EquipmentSlot::Chest => "chest",
        EquipmentSlot::Head => "head",
        EquipmentSlot::Body => "body",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Component;
    use crate::loot::enchant::{enchant, new_stack};
    use crate::protocol::Writer;

    fn equip(entries: &[(EquipmentSlot, ItemStack)]) -> PlayerEquipment {
        let mut equipment = PlayerEquipment::default();
        for (slot, stack) in entries {
            equipment.set(*slot, stack.clone());
        }
        equipment
    }

    fn item(name: &str) -> ItemStack {
        new_stack(name).unwrap()
    }

    fn enchanted(name: &str, enchantment: &str, level: i32) -> ItemStack {
        let mut stack = item(name);
        enchant(&mut stack, enchantment, level).unwrap();
        stack
    }

    fn with_modifiers(mut stack: ItemStack, modifiers: &[(i32, &str, f64, i32, i32)]) -> ItemStack {
        let mut writer = Writer::new();
        writer.varint(modifiers.len() as i32);
        for (kind, id, amount, operation, group) in modifiers {
            writer.varint(*kind).string(id).f64(*amount).varint(*operation).varint(*group);
        }
        writer.bool(true);
        stack.components.push(Component {
            type_id: ATTRIBUTE_MODIFIERS,
            data: writer.into_inner(),
        });
        stack
    }

    fn value(equipment: &PlayerEquipment, attribute: PlayerAttribute) -> f64 {
        player_attribute(equipment, attribute).unwrap()
    }

    #[test]
    fn bare_player_has_the_create_attributes_values() {
        let none = PlayerEquipment::default();
        for (attribute, expected) in [
            (PlayerAttribute::Armor, 0.0),
            (PlayerAttribute::ArmorToughness, 0.0),
            (PlayerAttribute::AttackDamage, 1.0),
            (PlayerAttribute::AttackKnockback, 0.0),
            (PlayerAttribute::AttackSpeed, 4.0),
            (PlayerAttribute::KnockbackResistance, 0.0),
            (PlayerAttribute::SweepingDamageRatio, 0.0),
            (PlayerAttribute::BurningTime, 1.0),
        ] {
            assert_eq!(value(&none, attribute), expected, "{attribute:?}");
        }
    }

    #[test]
    fn armor_uses_the_armor_item_defaults_in_its_own_slot() {
        let set = |material: &str| {
            equip(&[
                (EquipmentSlot::Feet, item(&format!("minecraft:{material}_boots"))),
                (EquipmentSlot::Legs, item(&format!("minecraft:{material}_leggings"))),
                (EquipmentSlot::Chest, item(&format!("minecraft:{material}_chestplate"))),
                (EquipmentSlot::Head, item(&format!("minecraft:{material}_helmet"))),
            ])
        };
        for (material, armor, toughness) in [
            ("leather", 7.0, 0.0),
            ("golden", 11.0, 0.0),
            ("chainmail", 12.0, 0.0),
            ("iron", 15.0, 0.0),
            ("diamond", 20.0, 8.0),
            ("netherite", 20.0, 12.0),
        ] {
            assert_eq!(value(&set(material), PlayerAttribute::Armor), armor, "{material}");
            assert_eq!(value(&set(material), PlayerAttribute::ArmorToughness), toughness);
        }
        let resistance = value(&set("netherite"), PlayerAttribute::KnockbackResistance);
        assert_eq!(resistance, (0..4).fold(0.0, |sum, _| sum + f64::from(0.1_f32)));
        assert_eq!(value(&set("diamond"), PlayerAttribute::KnockbackResistance), 0.0);
        let turtle = equip(&[(EquipmentSlot::Head, item("minecraft:turtle_helmet"))]);
        assert_eq!(value(&turtle, PlayerAttribute::Armor), 2.0);
        // Held armor gives nothing.
        let held = equip(&[(EquipmentSlot::MainHand, item("minecraft:iron_chestplate"))]);
        assert_eq!(value(&held, PlayerAttribute::Armor), 0.0);
    }

    #[test]
    fn weapon_modifiers_apply_only_in_the_main_hand() {
        let sword = item("minecraft:iron_sword");
        let held = equip(&[(EquipmentSlot::MainHand, sword.clone())]);
        // Iron sword: 3 + tier bonus 2, speed -2.4F.
        assert_eq!(value(&held, PlayerAttribute::AttackDamage), 6.0);
        assert_eq!(value(&held, PlayerAttribute::AttackSpeed), 4.0 + f64::from(-2.4_f32));
        let offhand = equip(&[(EquipmentSlot::OffHand, sword)]);
        assert_eq!(value(&offhand, PlayerAttribute::AttackDamage), 1.0);
        assert_eq!(value(&offhand, PlayerAttribute::AttackSpeed), 4.0);
    }

    #[test]
    fn component_modifiers_follow_the_java_operation_order_and_replace_defaults() {
        // attack_damage is registry ID 2; slot group 1 is mainhand, 3 is hand.
        let stack = with_modifiers(
            item("minecraft:stick"),
            &[(2, "a:add", 3.0, 0, 1), (2, "a:base", 0.5, 1, 3), (2, "a:total", 1.0, 2, 0), (2, "a:off", 9.0, 0, 2)],
        );
        let held = equip(&[(EquipmentSlot::MainHand, stack)]);
        // (1 + 3) + 4 * 0.5 = 6, then * (1 + 1).
        assert_eq!(value(&held, PlayerAttribute::AttackDamage), 12.0);

        // One explicit entry replaces the ArmorItem defaults; an empty list does not.
        let custom = with_modifiers(item("minecraft:iron_chestplate"), &[(0, "x", 1.0, 0, 8)]);
        let worn = equip(&[(EquipmentSlot::Chest, custom)]);
        assert_eq!(value(&worn, PlayerAttribute::Armor), 1.0);
        let empty = with_modifiers(item("minecraft:iron_chestplate"), &[]);
        assert_eq!(value(&equip(&[(EquipmentSlot::Chest, empty)]), PlayerAttribute::Armor), 6.0);

        // The later slot replaces a modifier with the same ID, also across operations.
        let first = with_modifiers(item("minecraft:stick"), &[(0, "same", 5.0, 0, 0)]);
        let second = with_modifiers(item("minecraft:stick"), &[(0, "minecraft:same", 2.0, 1, 0)]);
        let both = equip(&[(EquipmentSlot::MainHand, first), (EquipmentSlot::OffHand, second)]);
        assert_eq!(value(&both, PlayerAttribute::Armor), 0.0);
    }

    #[test]
    fn values_are_sanitized_to_the_attribute_range() {
        let huge = with_modifiers(item("minecraft:stick"), &[(0, "a", 100.0, 0, 0)]);
        assert_eq!(value(&equip(&[(EquipmentSlot::MainHand, huge)]), PlayerAttribute::Armor), 30.0);
        let nan = with_modifiers(item("minecraft:stick"), &[(0, "a", f64::NAN, 0, 0)]);
        assert_eq!(value(&equip(&[(EquipmentSlot::MainHand, nan)]), PlayerAttribute::Armor), 0.0);
    }

    #[test]
    fn enchantment_attribute_effects_need_a_matching_slot() {
        for (level, ratio) in [(1, 1.0_f32 / 2.0), (2, 2.0 / 3.0), (3, 3.0 / 4.0)] {
            let sword = enchanted("minecraft:iron_sword", "minecraft:sweeping_edge", level);
            let held = equip(&[(EquipmentSlot::MainHand, sword.clone())]);
            assert_eq!(value(&held, PlayerAttribute::SweepingDamageRatio), f64::from(ratio));
            let offhand = equip(&[(EquipmentSlot::OffHand, sword)]);
            assert_eq!(value(&offhand, PlayerAttribute::SweepingDamageRatio), 0.0);
        }
        let chest = enchanted("minecraft:iron_chestplate", "minecraft:fire_protection", 4);
        let worn = equip(&[(EquipmentSlot::Chest, chest.clone())]);
        let amount = f64::from(-0.15_f32 + -0.15_f32 * 3.0);
        assert_eq!(value(&worn, PlayerAttribute::BurningTime), 1.0 + amount);
        // The enchantment does not disturb the armor defaults.
        assert_eq!(value(&worn, PlayerAttribute::Armor), 6.0);
        let held = equip(&[(EquipmentSlot::MainHand, chest.clone())]);
        assert_eq!(value(&held, PlayerAttribute::BurningTime), 1.0);
        // Each slot has its own modifier ID, so two pieces add up and clamp at zero.
        let boots = enchanted("minecraft:iron_boots", "minecraft:fire_protection", 4);
        let both = equip(&[(EquipmentSlot::Chest, chest), (EquipmentSlot::Feet, boots)]);
        assert_eq!(value(&both, PlayerAttribute::BurningTime), 0.0);
    }
}
