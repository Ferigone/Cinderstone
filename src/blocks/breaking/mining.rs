//! `Player.getDestroySpeed`, `hasCorrectToolForDrops` and `BlockState.getDestroyProgress`.

use super::facts::{attack_restriction, block_facts, BlockFacts};
use super::tool::Tool;
use crate::inventory::ItemStack;
use crate::loot::enchant::item_enchantment_level;
use crate::loot::predicate::stack_item_id;
use anyhow::Result;

/// The player attributes that change mining speed, as the last equipment update left them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MiningAttributes {
    pub mining_efficiency: f64,
    pub block_break_speed: f64,
    pub submerged_mining_speed: f64,
}

impl Default for MiningAttributes {
    fn default() -> Self {
        Self { mining_efficiency: 0.0, block_break_speed: 1.0, submerged_mining_speed: 0.2 }
    }
}

impl MiningAttributes {
    /// Player defaults with the vanilla enchantment modifiers of the equipped items: Efficiency
    /// adds `level² + 1` in the main hand, Aqua Affinity adds `4 × level` times the base on the
    /// head. Item `attribute_modifiers` do not touch these attributes in vanilla.
    pub fn from_equipment(main_hand: &ItemStack, head: &ItemStack) -> Result<Self> {
        let efficiency = f64::from(item_enchantment_level(main_hand, "minecraft:efficiency")?);
        let aqua_affinity = f64::from(item_enchantment_level(head, "minecraft:aqua_affinity")?);
        let base = Self::default();
        Ok(Self {
            mining_efficiency: if efficiency > 0.0 { (efficiency * efficiency + 1.0).min(1024.0) } else { 0.0 },
            submerged_mining_speed: (base.submerged_mining_speed * (1.0 + 4.0 * aqua_affinity)).min(20.0),
            ..base
        })
    }
}

/// Everything the original reads from the player for one speed query.
#[derive(Clone, Debug)]
pub struct Miner<'a> {
    /// The live selected stack.
    pub main_hand: &'a ItemStack,
    pub attributes: MiningAttributes,
    /// Amplifiers of the active effects.
    pub haste: Option<i32>,
    pub conduit_power: Option<i32>,
    pub mining_fatigue: Option<i32>,
    pub eyes_in_water: bool,
    pub on_ground: bool,
}

impl Miner<'_> {
    fn tool_speed(&self, facts: &BlockFacts) -> Result<f32> {
        Ok(Tool::of(self.main_hand)?.map_or(1.0, |tool| tool.mining_speed(&facts.name)))
    }

    /// `Player.getDestroySpeed`.
    pub fn destroy_speed(&self, state: u32) -> Result<f32> {
        let mut speed = self.tool_speed(block_facts(state)?)?;
        if speed > 1.0 {
            speed += self.attributes.mining_efficiency as f32;
        }
        if self.haste.is_some() || self.conduit_power.is_some() {
            let amplifier = self.haste.unwrap_or(0).max(self.conduit_power.unwrap_or(0));
            speed *= 1.0 + amplifier.wrapping_add(1) as f32 * 0.2;
        }
        if let Some(amplifier) = self.mining_fatigue {
            speed *= match amplifier {
                0 => 0.3,
                1 => 0.09,
                2 => 0.0027,
                _ => 8.1e-4,
            };
        }
        speed *= self.attributes.block_break_speed as f32;
        if self.eyes_in_water {
            speed *= self.attributes.submerged_mining_speed as f32;
        }
        if !self.on_ground {
            speed /= 5.0;
        }
        Ok(speed)
    }

    /// `Player.hasCorrectToolForDrops`.
    pub fn has_correct_tool(&self, state: u32) -> Result<bool> {
        has_correct_tool(self.main_hand, state)
    }

    /// `BlockState.getDestroyProgress`: the share of the block destroyed in one tick.
    pub fn destroy_progress(&self, state: u32) -> Result<f32> {
        let facts = block_facts(state)?;
        if facts.overrides("getDestroyProgress").is_some() && is_sword(self.main_hand) {
            return Ok(1.0); // Bamboo and its sapling
        }
        if facts.hardness == -1.0 {
            return Ok(0.0);
        }
        let divisor = if self.has_correct_tool(state)? { 30 } else { 100 };
        Ok(self.destroy_speed(state)? / facts.hardness / divisor as f32)
    }
}

pub fn has_correct_tool(main_hand: &ItemStack, state: u32) -> Result<bool> {
    let facts = block_facts(state)?;
    Ok(!facts.requires_tool || Tool::of(main_hand)?.is_some_and(|tool| tool.is_correct_for_drops(&facts.name)))
}

fn is_sword(stack: &ItemStack) -> bool {
    attack_restriction(&stack_item_id(stack)) == Some("SwordItem")
}

/// `Item.canAttackBlock`: swords, maces and tridents never break blocks in creative mode. The
/// debug stick cycles a block state instead, which has no owner here and is refused.
pub fn can_attack_block(main_hand: &ItemStack, creative: bool) -> Result<bool> {
    match attack_restriction(&stack_item_id(main_hand)) {
        None => Ok(true),
        Some("DebugStickItem") => anyhow::bail!("the debug stick needs a block state owner"),
        Some(_) => Ok(!creative),
    }
}
