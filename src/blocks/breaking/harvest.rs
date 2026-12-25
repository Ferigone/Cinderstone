//! Tool wear, loot and experience of a block that a player has just removed.

use super::facts::{block_facts, AfterBreak};
use super::mining::has_correct_tool;
use super::tool::Tool;
use super::BlockPos;
use crate::entity::Position;
use crate::geometry::Vec3;
use crate::inventory::ItemStack;
use crate::item_entity::ItemState;
use crate::loot::enchant::{item_enchantment_level, item_enchantments};
use crate::loot::facts::{facts, Kind};
use crate::loot::function::{max_damage, set_damage_value};
use crate::loot::predicate::stack_item_id;
use crate::loot::sequences::{RandomSequences, RollRandom};
use crate::loot::vanilla::vanilla;
use crate::loot::{LootBlockEntity, LootContext, LootEntity, LootLevel, LootParams};
use crate::random::{LegacyRandomSource, RandomSource};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;

/// `Player.causeFoodExhaustion` of `Block.playerDestroy`.
pub const MINING_EXHAUSTION: f32 = 0.005;

fn in_tag(kind: Kind, tag: &str, member: &str) -> bool {
    facts().tag(kind, tag).is_some_and(|members| members.iter().any(|entry| entry == member))
}

/// `ItemStack.hurtAndBreak`. Returns the item when it broke; the stack is then empty.
///
/// Unbreaking is the only vanilla enchantment with an `item_damage` effect: each point of damage
/// draws one float, for armor and for other items with their own chance.
pub fn hurt_and_break(
    stack: &mut ItemStack,
    mut amount: i32,
    infinite_materials: bool,
    level_random: &mut dyn RandomSource,
) -> Result<Option<i32>> {
    if !stack.is_damageable()? || infinite_materials {
        return Ok(None);
    }
    if amount > 0 {
        let level = item_enchantment_level(stack, "minecraft:unbreaking")? as f32;
        if level > 0.0 {
            let armor = in_tag(Kind::Item, "minecraft:enchantable/armor", &stack_item_id(stack));
            let above = level - 1.0;
            let chance = if armor { (2.0 + 2.0 * above) / (10.0 + 5.0 * above) } else { (1.0 + above) / (2.0 + above) };
            amount -= (0..amount).filter(|_| level_random.next_f32() < chance).count() as i32;
        }
        if amount <= 0 {
            return Ok(None);
        }
    }
    let damage = stack.damage_value()?.wrapping_add(amount);
    set_damage_value(stack, damage)?;
    if damage < max_damage(stack)? {
        return Ok(None);
    }
    let item = stack.item_id;
    stack.count -= 1;
    if stack.count <= 0 {
        *stack = ItemStack::empty();
    }
    Ok(Some(item))
}

/// An item entity as `Block.popResource` creates it, with the default pickup delay.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemDrop {
    pub stack: ItemStack,
    pub position: Vec3,
    pub velocity: Vec3,
}

impl ItemDrop {
    /// Finish the `ItemEntity` with its own random source, which the caller creates now.
    pub fn into_entity(self, entity_id: i32, mut random: LegacyRandomSource) -> Result<(ItemState, LegacyRandomSource)> {
        let uuid = crate::container_drops::random_uuid(&mut random);
        let bob_offset = random.next_f32() * std::f32::consts::PI * 2.0_f32;
        let yaw = random.next_f32() * 360.0_f32;
        let position = Position { x: self.position.x, y: self.position.y, z: self.position.z, yaw, pitch: 0.0, on_ground: false };
        let mut state = ItemState::new(entity_id, uuid, position, self.velocity, self.stack)?;
        state.bob_offset = bob_offset;
        state.default_pickup_delay();
        Ok((state, random))
    }
}

/// `Block.popResource`. The position is drawn even when nothing will appear.
pub fn pop_resource(at: BlockPos, stack: ItemStack, do_tile_drops: bool, level_random: &mut dyn RandomSource) -> Option<ItemDrop> {
    let mut centre = |axis: i32| f64::from(axis) + 0.5 + (level_random.next_f64() * 0.5 + -0.25);
    let (x, y, z) = (centre(at.0), centre(at.1) - 0.125, centre(at.2));
    if stack.is_empty() || !do_tile_drops {
        return None;
    }
    let vx = level_random.next_f64() * 0.2 - 0.1;
    let vz = level_random.next_f64() * 0.2 - 0.1;
    Some(ItemDrop { stack, position: Vec3::new(x, y, z), velocity: Vec3::new(vx, 0.2, vz) })
}

/// The arguments of `Block.dropResources`.
#[derive(Default)]
pub struct DropSource<'a> {
    pub at: BlockPos,
    pub state: u32,
    /// The tool as it was before this block wore it; empty for a block that lost its support.
    pub tool: ItemStack,
    pub player: Option<&'a dyn LootEntity>,
    pub block_entity: Option<&'a dyn LootBlockEntity>,
    /// Stacks for `dynamic` entries, which shulker boxes and decorated pots supply.
    pub dynamic_drops: HashMap<String, Vec<ItemStack>>,
    pub do_tile_drops: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drops {
    pub items: Vec<ItemDrop>,
    /// Amount for `ExperienceOrb.award` at the block centre, after every item. Zero for none.
    pub experience: i32,
}

/// `Block.dropResources`: loot, one popped item per stack, then `spawnAfterBreak`.
pub fn drop_resources(
    source: DropSource,
    level: &dyn LootLevel,
    level_random: &mut dyn RandomSource,
    sequences: &mut RandomSequences,
) -> Result<Drops> {
    let block = block_facts(source.state)?;
    let quiet = item_enchantments(&source.tool, false)?
        .iter()
        .any(|(name, _)| in_tag(Kind::Enchantment, "minecraft:prevents_infested_spawns", name));
    if block.after_break == AfterBreak::Infested && source.do_tile_drops && !quiet {
        bail!("{} releases a silverfish, which has no entity owner", block.name);
    }
    if block.overrides("getDrops") == Some("MovingPistonBlock") {
        bail!("{} drops the block it carries", block.name);
    }
    let silk_touch = item_enchantment_level(&source.tool, "minecraft:silk_touch")? > 0;
    let table = match &block.loot_table {
        None => None,
        Some(key) => Some(vanilla().get(key).with_context(|| format!("no loot table {key}"))?),
    };
    let mut stacks = Vec::new();
    if let Some(table) = table {
        let params = LootParams {
            origin: Some([f64::from(source.at.0) + 0.5, f64::from(source.at.1) + 0.5, f64::from(source.at.2) + 0.5]),
            block_state: Some(source.state),
            tool: Some(source.tool),
            this_entity: source.player,
            block_entity: source.block_entity,
            dynamic_drops: source.dynamic_drops,
            ..LootParams::default()
        };
        let mut roll = RollRandom::select(0, table.random_sequence.as_deref(), sequences, level_random);
        stacks = table.get_random_items(&mut LootContext::new(params, &mut roll, level, vanilla()))?;
    }
    let items = stacks
        .into_iter()
        .filter_map(|stack| pop_resource(source.at, stack, source.do_tile_drops, level_random))
        .collect();
    let experience = match block.after_break {
        AfterBreak::Nothing | AfterBreak::Infested => 0,
        AfterBreak::Experience { min, max } => {
            // The amount is drawn before Silk Touch sets it to zero.
            let amount = if min == max { min } else { min + level_random.next_bounded_i32(max - min + 1)? };
            if silk_touch { 0 } else { amount }
        }
        AfterBreak::Spawner => 15 + level_random.next_bounded_i32(15)? + level_random.next_bounded_i32(15)?,
    };
    Ok(Drops { items, experience: if source.do_tile_drops { experience } else { 0 } })
}

/// What happened to the held item when a block was mined with it (`ItemStack.mineBlock`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolUse {
    /// Item that wore out: entity event 47, then the `broken` statistic.
    pub broke: Option<i32>,
    /// Item whose `used` statistic grows by one, after `broke`.
    pub used: Option<i32>,
}

/// `ItemStack.mineBlock`: wear the stack and tell which statistics follow.
pub fn mine_block(stack: &mut ItemStack, state: u32, infinite_materials: bool, level_random: &mut dyn RandomSource) -> Result<ToolUse> {
    if stack.is_empty() {
        return Ok(ToolUse::default());
    }
    let item = stack.item_id;
    let block = block_facts(state)?;
    if stack_item_id(stack) == "minecraft:shears" {
        let broke = if in_tag(Kind::Block, "minecraft:fire", &block.name) {
            None
        } else {
            hurt_and_break(stack, 1, infinite_materials, level_random)?
        };
        const SHEARED: [&str; 7] = ["cobweb", "short_grass", "fern", "dead_bush", "hanging_roots", "vine", "tripwire"];
        let used = in_tag(Kind::Block, "minecraft:leaves", &block.name)
            || in_tag(Kind::Block, "minecraft:wool", &block.name)
            || SHEARED.contains(&block.name.trim_start_matches("minecraft:"));
        return Ok(ToolUse { broke, used: used.then_some(item) });
    }
    let Some(tool) = Tool::of(stack)? else {
        return Ok(ToolUse::default());
    };
    let broke = if block.hardness != 0.0 && tool.damage_per_block > 0 {
        hurt_and_break(stack, tool.damage_per_block, infinite_materials, level_random)?
    } else {
        None
    };
    Ok(ToolUse { broke, used: Some(item) })
}

/// Result of the part of `destroyBlock` that follows the removal, for a player who is not in
/// creative mode.
#[derive(Clone, Debug, PartialEq)]
pub struct Harvest {
    /// The held stack after wear.
    pub tool: ItemStack,
    pub tool_use: ToolUse,
    /// Present when the block was removed with a correct tool: `Block.playerDestroy` awards the
    /// `mined` statistic and [`MINING_EXHAUSTION`], then drops these.
    pub drops: Option<Drops>,
}

/// Wear the held tool, then drop the block's resources. `source.tool` is the live held stack and
/// `removed` whether the level changed.
pub fn harvest(
    source: DropSource,
    removed: bool,
    infinite_materials: bool,
    level: &dyn LootLevel,
    level_random: &mut dyn RandomSource,
    sequences: &mut RandomSequences,
) -> Result<Harvest> {
    let mut tool = source.tool.clone();
    let correct = has_correct_tool(&tool, source.state)?;
    let tool_use = mine_block(&mut tool, source.state, infinite_materials, level_random)?;
    let drops = if removed && correct { Some(drop_resources(source, level, level_random, sequences)?) } else { None };
    Ok(Harvest { tool, tool_use, drops })
}
