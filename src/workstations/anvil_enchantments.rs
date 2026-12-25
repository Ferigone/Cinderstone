//! The configured enchantment registry as the owner of an anvil merge.
//!
//! A holder is the registry index of `loot::facts`, and entries are walked in
//! ascending index. Java walks `ItemEnchantments`, an open hash map whose keys
//! (`Holder.Reference`) hash by identity: which of two exclusive enchantments
//! of one book reaches the item differs between two runs of the same server.
//! Ascending order is one of the results Java can give, and it is stable.
use super::anvil::{
    AnvilEnchantmentDefinition, AnvilEnchantmentEntry, AnvilEnchantmentHolder, AnvilEnchantmentSession,
    AnvilEnchantmentSnapshot,
};
use crate::{
    inventory::{self, ItemStack},
    loot::{enchant, facts::facts},
};
use anyhow::{ensure, Context, Result};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug)]
struct Holder(usize);
#[derive(Debug)]
struct Registry;

/// The registry is captured once per process, so all snapshots are the same.
pub fn snapshot() -> AnvilEnchantmentSnapshot {
    Arc::new(Registry)
}
pub fn validate_snapshot(snapshot: Option<&AnvilEnchantmentSnapshot>) -> Result<()> {
    ensure!(
        snapshot.is_some_and(|snapshot| snapshot.as_ref().as_any().is::<Registry>()),
        "the anvil enchantments belong to another registry"
    );
    Ok(())
}

fn index(holder: &AnvilEnchantmentHolder) -> Result<usize> {
    Ok(holder.as_ref().as_any().downcast_ref::<Holder>().context("foreign enchantment holder")?.0)
}

/// `EnchantmentHelper.getEnchantmentsForCrafting`, by registry index.
fn enchantments(stack: &ItemStack) -> Result<BTreeMap<usize, i32>> {
    enchant::item_enchantments(stack, enchant::is_enchanted_book(stack))?
        .into_iter()
        .map(|(name, level)| Ok((facts().enchantment_id(&name).context("unknown enchantment")?, level)))
        .collect()
}

#[derive(Debug)]
struct Session {
    merged: BTreeMap<usize, i32>,
    incoming: BTreeMap<usize, i32>,
}

pub fn begin_merge(base: &ItemStack, addition: &ItemStack) -> Result<Box<dyn AnvilEnchantmentSession>> {
    Ok(Box::new(Session { merged: enchantments(base)?, incoming: enchantments(addition)? }))
}

impl AnvilEnchantmentSession for Session {
    fn incoming_entries(&self) -> Result<Vec<AnvilEnchantmentEntry>> {
        Ok(self.incoming.iter().map(|(index, level)| AnvilEnchantmentEntry { holder: Arc::new(Holder(*index)), level: *level }).collect())
    }
    fn incoming_encounter_order_certified(&self) -> bool {
        true
    }
    fn current_holders(&self) -> Result<Vec<AnvilEnchantmentHolder>> {
        Ok(self.merged.keys().map(|index| Arc::new(Holder(*index)) as AnvilEnchantmentHolder).collect())
    }
    fn same_holder(&self, a: &AnvilEnchantmentHolder, b: &AnvilEnchantmentHolder) -> Result<bool> {
        Ok(index(a)? == index(b)?)
    }
    fn current_level(&self, holder: &AnvilEnchantmentHolder) -> Result<i32> {
        Ok(self.merged.get(&index(holder)?).copied().unwrap_or(0))
    }
    fn definition(&self, holder: &AnvilEnchantmentHolder) -> Result<AnvilEnchantmentDefinition> {
        let fact = facts().enchantment_by_index(index(holder)?).context("unknown enchantment")?;
        Ok(AnvilEnchantmentDefinition { max_level: fact.max_level, anvil_cost: fact.anvil_cost })
    }
    fn can_enchant(&self, holder: &AnvilEnchantmentHolder, base: &ItemStack) -> Result<bool> {
        can_enchant(index(holder)?, base)
    }
    fn are_compatible(&self, a: &AnvilEnchantmentHolder, b: &AnvilEnchantmentHolder) -> Result<bool> {
        Ok(enchant::are_compatible(index(a)?, index(b)?))
    }
    fn set_level(&mut self, holder: &AnvilEnchantmentHolder, level: i32) -> Result<()> {
        let index = index(holder)?;
        if level <= 0 {
            self.merged.remove(&index);
        } else {
            self.merged.insert(index, level.min(255));
        }
        Ok(())
    }
    fn write_back(&self, output: &mut ItemStack) -> Result<()> {
        // The output is a copy of the base, so every entry it holds is merged.
        enchant::update_enchantments(output, |entries| {
            for (index, level) in &self.merged {
                entries.set(&facts().enchantments[*index].id, *level);
            }
            Ok(())
        })
        .map_err(|error| anyhow::anyhow!("anvil enchantments: {error}"))
    }
}

/// `Enchantment.canEnchant(stack)`: the supported items of the definition.
pub fn can_enchant(enchantment: usize, stack: &ItemStack) -> Result<bool> {
    let fact = facts().enchantment_by_index(enchantment).context("unknown enchantment")?;
    let item = inventory::item_name(stack.item_id).context("unknown item registry ID")?;
    Ok(fact.is_supported_item(&crate::loot::facts::canonical(item)))
}

#[cfg(test)]
mod tests {
    use super::super::anvil::{AnvilContext, AnvilPlayer, AnvilState};
    use super::*;
    use crate::nbt::JavaString;
    use serde_json::Value;

    #[derive(Debug)]
    struct Vanilla;
    impl AnvilContext for Vanilla {
        fn enchantment_snapshot(&self) -> Result<Option<AnvilEnchantmentSnapshot>> {
            Ok(Some(snapshot()))
        }
        fn validate_enchantment_snapshot(&self, snapshot: Option<&AnvilEnchantmentSnapshot>) -> Result<()> {
            validate_snapshot(snapshot)
        }
        fn begin_enchantment_merge(&mut self, base: &ItemStack, addition: &ItemStack, _: &AnvilEnchantmentSnapshot) -> Result<Box<dyn AnvilEnchantmentSession>> {
            begin_merge(base, addition)
        }
        fn is_valid_repair_item(&mut self, base: &ItemStack, addition: &ItemStack) -> Result<bool> {
            crate::item_names::is_valid_repair_item(base, addition)
        }
        fn hover_name(&mut self, stack: &ItemStack) -> Result<JavaString> {
            crate::item_names::hover_name(stack)
        }
    }

    fn stack(value: &Value) -> ItemStack {
        let text = value.as_str().unwrap();
        let bytes = (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect::<Vec<_>>();
        ItemStack::decode_exact(&bytes).unwrap()
    }

    #[test]
    fn results_match_the_original_menu() -> Result<()> {
        let vectors: Value = serde_json::from_str(include_str!("../../fixtures/anvil-result-vectors.json"))?;
        let rows = vectors["anvil"].as_array().unwrap();
        assert!(rows.len() > 400);
        for row in rows {
            let player = AnvilPlayer { instabuild: row["creative"].as_bool().unwrap(), experience_level: 0 };
            let mut state = AnvilState::default();
            state.set_input(0, stack(&row["base"]), player, &mut Vanilla).with_context(|| row.to_string())?;
            state.set_input(1, stack(&row["addition"]), player, &mut Vanilla).with_context(|| row.to_string())?;
            if let Some(name) = row["name"].as_str() {
                state.set_item_name(&name.into(), player, &mut Vanilla).with_context(|| row.to_string())?;
            }
            let (preview, expected) = (state.preview(), stack(&row["result"]));
            assert_eq!(
                (preview.level_cost, preview.repair_material_count, preview.stack.is_empty()),
                (row["cost"].as_i64().unwrap() as i32, row["materials"].as_i64().unwrap() as i32, expected.is_empty()),
                "{row}"
            );
            if !expected.is_empty() {
                assert_eq!(preview.stack.count, expected.count, "{row}");
                assert!(preview.stack.same_item_same_components(&expected)?, "{:?} {row}", preview.stack);
            }
        }
        Ok(())
    }

    #[test]
    fn the_first_of_two_exclusive_enchantments_stays() -> Result<()> {
        let sword = ItemStack::new(crate::item_use::item_id("iron_sword")?, 1)?;
        let mut book = ItemStack::new(crate::item_use::item_id("enchanted_book")?, 1)?;
        for name in ["minecraft:smite", "minecraft:sharpness"] {
            enchant::enchant(&mut book, name, 1).unwrap();
        }
        let player = AnvilPlayer { instabuild: false, experience_level: 30 };
        let result = super::super::anvil::create_result(&[sword, book], None, player, &mut Vanilla)?;
        assert_eq!(enchant::item_enchantments(&result.stack, false).unwrap(), [("minecraft:sharpness".to_owned(), 1)]);
        assert_eq!(result.level_cost, 2);
        Ok(())
    }
}
