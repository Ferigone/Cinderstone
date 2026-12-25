// SPDX-License-Identifier: GPL-2.0-only
//! `AttributeMap` of a player: base values, modifiers and what must be sent.
//!
//! Attribute instances appear when something first touches them, as in Java:
//! only those are saved and sent when another client starts to see the player.

use crate::combat::attributes::{
    stack_attribute_modifiers, Definition, Key, Listener, PlayerAttribute,
};
use crate::effects::attribute_instance::{AttributeInstance, Modifier, Operation};
use crate::effects::definitions::BUILTIN_ATTRIBUTE_SPECS;
use crate::equipment::{equipment_matches, EquipmentSlot, PlayerEquipment};
use crate::inventory::ItemStack;
use crate::protocol::{Packet, Writer};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// One entry of the update-attributes packet.
#[derive(Clone, Debug, PartialEq)]
pub struct AttributeSnapshot {
    pub attribute: i32,
    pub base: f64,
    pub modifiers: Vec<(String, f64, i32)>,
}

/// `AttributeInstance.save`: only permanent modifiers are kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedAttribute {
    pub id: String,
    pub base: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<SavedModifier>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedModifier {
    pub id: String,
    pub amount: f64,
    pub operation: i32,
}

pub fn operation(id: i32) -> Option<Operation> {
    Some(match id {
        0 => Operation::AddValue,
        1 => Operation::AddMultipliedBase,
        2 => Operation::AddMultipliedTotal,
        _ => return None,
    })
}

impl SavedAttribute {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            BUILTIN_ATTRIBUTE_SPECS.iter().any(|spec| spec.name == self.id),
            "unknown saved attribute {}",
            self.id
        );
        ensure!(self.base.is_finite(), "saved attribute base is not finite");
        for modifier in &self.modifiers {
            ensure!(modifier.amount.is_finite(), "saved modifier amount is not finite");
            ensure!(operation(modifier.operation).is_some(), "unknown saved modifier operation");
        }
        Ok(())
    }
}

type Instance = AttributeInstance<Definition, Key>;

/// A slot whose stack was replaced. Java starts and stops the location effects
/// of the stacks once for each of their modifiers.
#[derive(Clone, Debug)]
pub struct ReplacedStack {
    pub slot: EquipmentSlot,
    pub old: ItemStack,
    pub old_modifiers: usize,
    pub new_modifiers: usize,
}

pub struct PlayerAttributes {
    instances: BTreeMap<i32, Instance>,
    /// Current values, so that readers need no mutable access.
    values: [f64; 31],
    to_update: BTreeSet<i32>,
    to_sync: BTreeSet<i32>,
}

impl Default for PlayerAttributes {
    fn default() -> Self {
        let mut values = [0.; 31];
        for attribute in PlayerAttribute::ALL {
            values[attribute as usize] = attribute.base_value();
        }
        Self {
            instances: BTreeMap::new(),
            values,
            to_update: BTreeSet::new(),
            to_sync: BTreeSet::new(),
        }
    }
}

impl PlayerAttributes {
    pub fn value(&self, attribute: PlayerAttribute) -> f64 {
        self.values[attribute as usize]
    }

    pub fn base(&self, attribute: PlayerAttribute) -> f64 {
        self.instances
            .get(&attribute.id())
            .map_or(attribute.base_value(), |instance| instance.base_value())
    }

    /// `getAttribute`: creates the instance, which also marks it as changed.
    fn instance(&mut self, attribute: PlayerAttribute) -> &mut Instance {
        let id = attribute.id();
        if !self.instances.contains_key(&id) {
            let mut instance = AttributeInstance::new(Arc::new(Definition(attribute.spec())));
            let Ok(()) = instance.set_base_value(attribute.base_value(), &mut Listener);
            self.instances.insert(id, instance);
            self.changed(attribute);
        }
        self.instances.get_mut(&id).expect("the instance was just created")
    }

    fn changed(&mut self, attribute: PlayerAttribute) {
        let id = attribute.id();
        if let Some(instance) = self.instances.get_mut(&id) {
            self.values[attribute as usize] = instance.value();
        }
        self.to_update.insert(id);
        if attribute.spec().syncable {
            self.to_sync.insert(id);
        }
    }

    /// `/attribute` and `AttributeInstance.setBaseValue`.
    pub fn set_base(&mut self, attribute: PlayerAttribute, value: f64) {
        let instance = self.instance(attribute);
        if instance.base_value() == value {
            return;
        }
        let Ok(()) = instance.set_base_value(value, &mut Listener);
        self.changed(attribute);
    }

    /// The amount and the operation of one modifier.
    pub fn modifier(&self, attribute: PlayerAttribute, id: &str) -> Option<(f64, Operation)> {
        let modifier = self.instances.get(&attribute.id())?.modifier(&Key::new(id))?;
        Some((modifier.amount(), modifier.operation()))
    }

    pub fn remove(&mut self, attribute: PlayerAttribute, id: &str) -> bool {
        self.remove_key(attribute, &Key::new(id))
    }

    fn remove_key(&mut self, attribute: PlayerAttribute, id: &Key) -> bool {
        let Ok(removed) = self.instance(attribute).remove_modifier_by_id(id, &mut Listener);
        if removed {
            self.changed(attribute);
        }
        removed
    }

    /// Replaces a modifier with the same ID, if there is one.
    pub fn put(
        &mut self,
        attribute: PlayerAttribute,
        id: &str,
        amount: f64,
        operation: Operation,
        permanent: bool,
    ) {
        self.put_modifier(attribute, Modifier::new(Key::new(id), amount, operation), permanent);
    }

    fn put_modifier(&mut self, attribute: PlayerAttribute, modifier: Modifier<Key>, permanent: bool) {
        self.remove_key(attribute, modifier.id());
        let (instance, modifier) = (self.instance(attribute), Arc::new(modifier));
        // Neither call can fail: the ID was just removed.
        let _ = if permanent {
            instance.add_permanent_modifier(modifier, &mut Listener)
        } else {
            instance.add_transient_modifier(modifier, &mut Listener)
        };
        self.changed(attribute);
    }

    /// Adds or removes a transient modifier that depends on a condition, and
    /// leaves the attribute alone when it is already right.
    pub fn set_transient(
        &mut self,
        attribute: PlayerAttribute,
        id: &str,
        modifier: Option<(f64, Operation)>,
    ) {
        if self.modifier(attribute, id) == modifier {
            return;
        }
        match modifier {
            Some((amount, operation)) => self.put(attribute, id, amount, operation, false),
            None => {
                self.remove(attribute, id);
            }
        }
    }

    /// The attribute part of `LivingEntity.collectEquipmentChanges`: first the
    /// modifiers of all replaced stacks go, then those of the new ones come.
    pub fn change_equipment(
        &mut self,
        last: &mut PlayerEquipment,
        current: &PlayerEquipment,
    ) -> Result<Vec<ReplacedStack>> {
        let mut changed = Vec::new();
        for slot in EquipmentSlot::ALL {
            if !equipment_matches(last.get(slot), current.get(slot))? {
                changed.push((
                    slot,
                    stack_attribute_modifiers(last.get(slot), slot)?,
                    stack_attribute_modifiers(current.get(slot), slot)?,
                ));
            }
        }
        for (_, old, _) in &changed {
            for (id, modifier) in old {
                if let Some(attribute) = PlayerAttribute::from_id(*id) {
                    self.remove_key(attribute, modifier.id());
                }
            }
        }
        let mut replaced = Vec::new();
        for (slot, old, new) in changed {
            replaced.push(ReplacedStack {
                slot,
                old: last.get(slot).clone(),
                old_modifiers: old.len(),
                new_modifiers: new.len(),
            });
            for (id, modifier) in new {
                if let Some(attribute) = PlayerAttribute::from_id(id) {
                    self.put_modifier(attribute, modifier, false);
                }
            }
            last.set(slot, current.get(slot).clone());
        }
        Ok(replaced)
    }

    /// `getAttributesToUpdate`, cleared as `refreshDirtyAttributes` does.
    pub fn take_updates(&mut self) -> BTreeSet<i32> {
        std::mem::take(&mut self.to_update)
    }

    /// `getAttributesToSync`, cleared as `ServerEntity` does.
    pub fn take_sync(&mut self) -> Vec<AttributeSnapshot> {
        std::mem::take(&mut self.to_sync).into_iter().filter_map(|id| self.snapshot(id)).collect()
    }

    /// `getSyncableAttributes`, for a client that starts to see the player.
    pub fn syncable(&self) -> Vec<AttributeSnapshot> {
        self.instances
            .keys()
            .filter(|id| BUILTIN_ATTRIBUTE_SPECS[**id as usize].syncable)
            .filter_map(|id| self.snapshot(*id))
            .collect()
    }

    fn snapshot(&self, id: i32) -> Option<AttributeSnapshot> {
        let instance = self.instances.get(&id)?;
        Some(AttributeSnapshot {
            attribute: id,
            base: instance.base_value(),
            modifiers: instance
                .modifiers()
                .iter()
                .map(|m| (m.id().as_str().to_owned(), m.amount(), m.operation() as i32))
                .collect(),
        })
    }

    pub fn save(&self) -> Vec<SavedAttribute> {
        self.instances
            .iter()
            .map(|(id, instance)| SavedAttribute {
                id: BUILTIN_ATTRIBUTE_SPECS[*id as usize].name.to_owned(),
                base: instance.base_value(),
                modifiers: instance
                    .permanent_modifiers()
                    .iter()
                    .map(|m| SavedModifier {
                        id: m.id().as_str().to_owned(),
                        amount: m.amount(),
                        operation: m.operation() as i32,
                    })
                    .collect(),
            })
            .collect()
    }

    /// `AttributeMap.load`. Attributes that a player does not have are skipped.
    pub fn load(saved: &[SavedAttribute]) -> Result<Self> {
        let mut attributes = Self::default();
        for entry in saved {
            let Some(attribute) =
                PlayerAttribute::ALL.into_iter().find(|attribute| attribute.spec().name == entry.id)
            else {
                continue;
            };
            attributes.set_base(attribute, entry.base);
            for modifier in &entry.modifiers {
                let operation = operation(modifier.operation).context("unknown modifier operation")?;
                attributes.put(attribute, &modifier.id, modifier.amount, operation, true);
            }
        }
        Ok(attributes)
    }

    /// `ServerPlayer.restoreFrom` after a death: `assignBaseValues`.
    pub fn respawned(&self) -> Self {
        let mut attributes = Self::default();
        for (id, instance) in &self.instances {
            if let Some(attribute) = PlayerAttribute::from_id(*id) {
                attributes.set_base(attribute, instance.base_value());
            }
        }
        attributes
    }
}

/// `ClientboundUpdateAttributesPacket`.
pub fn update_attributes_packet(entity_id: i32, attributes: &[AttributeSnapshot]) -> Packet {
    let mut writer = Writer::new();
    writer.varint(entity_id).varint(attributes.len() as i32);
    for entry in attributes {
        writer.varint(entry.attribute).f64(entry.base).varint(entry.modifiers.len() as i32);
        for (id, amount, operation) in &entry.modifiers {
            writer.string(id).f64(*amount).varint(*operation);
        }
    }
    Packet { id: 0x75, payload: writer.into_inner() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loot::enchant::{enchant, new_stack};

    fn worn(slot: EquipmentSlot, item: &str, enchantment: &str, level: i32) -> PlayerEquipment {
        let mut stack = new_stack(item).unwrap();
        enchant(&mut stack, enchantment, level).unwrap();
        let mut equipment = PlayerEquipment::default();
        equipment.set(slot, stack);
        equipment
    }

    #[test]
    fn equipment_modifiers_come_and_go_with_the_stack() {
        use EquipmentSlot::*;
        use PlayerAttribute as A;
        for (slot, item, enchantment, level, attribute, expected) in [
            (MainHand, "diamond_pickaxe", "efficiency", 5, A::MiningEfficiency, 26.),
            (Head, "iron_helmet", "aqua_affinity", 1, A::SubmergedMiningSpeed, 0.2 * 5.),
            (Head, "iron_helmet", "respiration", 3, A::OxygenBonus, 3.),
            (Feet, "iron_boots", "depth_strider", 3, A::WaterMovementEfficiency, 1.),
            (Legs, "iron_leggings", "swift_sneak", 1, A::SneakingSpeed, 0.3 + f64::from(0.15_f32)),
            (Chest, "iron_chestplate", "blast_protection", 1, A::ExplosionKnockbackResistance, f64::from(0.15_f32)),
        ] {
            let mut attributes = PlayerAttributes::default();
            let base = attributes.value(attribute);
            let mut last = PlayerEquipment::default();
            let item = format!("minecraft:{item}");
            let equipment = worn(slot, &item, &format!("minecraft:{enchantment}"), level);
            let replaced = attributes.change_equipment(&mut last, &equipment).unwrap();
            assert_eq!(replaced.iter().map(|stack| stack.slot).collect::<Vec<_>>(), [slot]);
            assert_eq!(attributes.value(attribute), expected, "{enchantment}");
            assert!(attributes.change_equipment(&mut last, &equipment).unwrap().is_empty());
            attributes.change_equipment(&mut last, &PlayerEquipment::default()).unwrap();
            assert_eq!(attributes.value(attribute), base, "{enchantment}");
        }
    }

    #[test]
    fn only_touched_and_syncable_attributes_are_sent() {
        let mut attributes = PlayerAttributes::default();
        assert!(attributes.take_sync().is_empty() && attributes.syncable().is_empty());
        attributes.put(PlayerAttribute::AttackDamage, "effect.strength", 3., Operation::AddValue, true);
        attributes.put(PlayerAttribute::MiningEfficiency, "a", 26., Operation::AddValue, false);
        let sent = attributes.take_sync();
        assert_eq!(sent.len(), 1);
        let mut expected = Writer::new();
        expected.varint(7).varint(1).varint(19).f64(0.).varint(1).string("minecraft:a").f64(26.).varint(0);
        assert_eq!(update_attributes_packet(7, &sent).payload, expected.into_inner());
        assert!(attributes.take_sync().is_empty());
        assert_eq!(attributes.syncable(), sent);
    }

    #[test]
    fn saving_keeps_permanent_modifiers_and_respawning_keeps_bases() {
        let mut attributes = PlayerAttributes::default();
        attributes.set_base(PlayerAttribute::MaxHealth, 30.);
        attributes.put(PlayerAttribute::MaxHealth, "p", 4., Operation::AddValue, true);
        attributes.put(PlayerAttribute::MaxHealth, "t", 8., Operation::AddValue, false);
        assert_eq!(attributes.value(PlayerAttribute::MaxHealth), 42.);
        let loaded = PlayerAttributes::load(&attributes.save()).unwrap();
        assert_eq!(loaded.value(PlayerAttribute::MaxHealth), 34.);
        assert_eq!(loaded.save(), attributes.save());
        assert_eq!(attributes.respawned().value(PlayerAttribute::MaxHealth), 30.);
    }
}
