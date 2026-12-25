//! The `tool` component and the adventure mode components `can_break` and `can_place_on`.

use crate::inventory::ItemStack;
use crate::loot::facts::{facts, Kind};
use crate::loot::predicate::{StatePropertiesPredicate, ValueMatcher};
use crate::protocol::Reader;
use anyhow::{ensure, Context, Result};

const TOOL: i32 = 22;
const CAN_PLACE_ON: i32 = 10;
const CAN_BREAK: i32 = 11;

/// `HolderSet<Block>`: a tag or a list of registry IDs. An unknown tag is empty, as in Java.
#[derive(Clone, Debug, PartialEq, Eq)]
enum BlockSet {
    Tag(String),
    Direct(Vec<i32>),
}

impl BlockSet {
    fn decode(reader: &mut Reader) -> Result<Self> {
        let size = reader.varint()?;
        if size == 0 {
            return Ok(Self::Tag(reader.string(32767)?));
        }
        ensure!(size > 0, "negative holder set size");
        Ok(Self::Direct((1..size).map(|_| reader.varint()).collect::<Result<_>>()?))
    }

    fn contains(&self, block: &str) -> bool {
        match self {
            Self::Tag(tag) => facts().tag(Kind::Block, tag).is_some_and(|members| members.iter().any(|member| member == block)),
            Self::Direct(ids) => ids.iter().any(|id| {
                usize::try_from(*id).ok().and_then(|id| facts().registries.block.get(id)).is_some_and(|member| member == block)
            }),
        }
    }
}

fn optional<T>(reader: &mut Reader, decode: impl FnOnce(&mut Reader) -> Result<T>) -> Result<Option<T>> {
    reader.bool()?.then(|| decode(reader)).transpose()
}

#[derive(Clone, Debug)]
struct Rule {
    blocks: BlockSet,
    speed: Option<f32>,
    correct: Option<bool>,
}

/// `net.minecraft.world.item.component.Tool`.
#[derive(Clone, Debug)]
pub struct Tool {
    rules: Vec<Rule>,
    default_speed: f32,
    pub damage_per_block: i32,
}

impl Tool {
    /// The effective component of a stack: its patch or the item prototype.
    pub fn of(stack: &ItemStack) -> Result<Option<Self>> {
        stack.effective_component_bytes(TOOL).map(Self::decode).transpose()
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader::new(bytes);
        let count = reader.varint()?;
        let rules = (0..count)
            .map(|_| {
                Ok(Rule {
                    blocks: BlockSet::decode(&mut reader)?,
                    speed: optional(&mut reader, |r| r.f32())?,
                    correct: optional(&mut reader, |r| r.bool())?,
                })
            })
            .collect::<Result<_>>()?;
        let tool = Self { rules, default_speed: reader.f32()?, damage_per_block: reader.varint()? };
        reader.finish()?;
        Ok(tool)
    }

    /// `getMiningSpeed`: the first matching rule that sets a speed.
    pub fn mining_speed(&self, block: &str) -> f32 {
        self.rules
            .iter()
            .filter_map(|rule| rule.speed.filter(|_| rule.blocks.contains(block)))
            .next()
            .unwrap_or(self.default_speed)
    }

    /// `isCorrectForDrops`: the first matching rule that decides it.
    pub fn is_correct_for_drops(&self, block: &str) -> bool {
        self.rules
            .iter()
            .filter_map(|rule| rule.correct.filter(|_| rule.blocks.contains(block)))
            .next()
            .unwrap_or(false)
    }
}

/// `ItemStack.canBreakBlockInAdventureMode`.
pub fn can_break_in_adventure(stack: &ItemStack, state: u32) -> Result<bool> {
    adventure_predicate(stack, CAN_BREAK, state)
}

/// `ItemStack.canPlaceOnBlockInAdventureMode`, asked about the clicked block.
pub fn can_place_on_in_adventure(stack: &ItemStack, state: u32) -> Result<bool> {
    adventure_predicate(stack, CAN_PLACE_ON, state)
}

/// `AdventureModePredicate.test`. A result that depends on block entity data is refused.
fn adventure_predicate(stack: &ItemStack, component: i32, state: u32) -> Result<bool> {
    let Some(bytes) = stack.effective_component_bytes(component) else {
        return Ok(false);
    };
    let block = crate::placement::placement_block_name(state)?;
    let mut undecided = false;
    let mut reader = Reader::new(bytes);
    for _ in 0..reader.varint()? {
        let blocks = optional(&mut reader, BlockSet::decode)?;
        let properties = optional(&mut reader, state_properties)?;
        let nbt = reader.bool()?;
        if nbt {
            let (_, length) = crate::nbt::Tag::decode_anonymous_prefix(reader.remaining())?;
            reader.bytes(length)?;
        }
        let state_matches = properties.map_or(Ok(true), |predicate| predicate.matches(state))?;
        if blocks.is_none_or(|set| set.contains(block)) && state_matches {
            if !nbt {
                return Ok(true);
            }
            undecided |= crate::fire_simulation::has_block_entity(state)?;
        }
    }
    ensure!(!undecided, "adventure predicates on block entity data are not supported");
    Ok(false)
}

fn state_properties(reader: &mut Reader) -> Result<StatePropertiesPredicate> {
    let count = reader.varint()?;
    let properties = (0..count)
        .map(|_| {
            let name = reader.string(32767)?;
            let matcher = if reader.bool()? {
                ValueMatcher::Exact(reader.string(32767)?)
            } else {
                ValueMatcher::Ranged {
                    min: optional(reader, |r| r.string(32767))?,
                    max: optional(reader, |r| r.string(32767))?,
                }
            };
            Ok((name, matcher))
        })
        .collect::<Result<_>>()
        .context("adventure state predicate")?;
    Ok(StatePropertiesPredicate { properties })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{nbt::Tag, placement::block_named, protocol::Writer};

    /// One predicate for a single block, with an optional data compound.
    fn predicate(w: &mut Writer, block: &str, nbt: bool) {
        let id = facts().registries.block.iter().position(|name| name == block).unwrap();
        w.bool(true).varint(2).varint(id as i32).bool(false).bool(nbt);
        if nbt {
            w.raw(&Tag::Compound(vec![("Lock".into(), Tag::String("key".into()))]).encode_anonymous().unwrap());
        }
    }
    fn stack(component: i32, predicates: &[(&str, bool)]) -> ItemStack {
        let mut w = Writer::new();
        w.varint(predicates.len() as i32);
        for (block, nbt) in predicates { predicate(&mut w, block, *nbt); }
        w.bool(true);
        let mut stack = ItemStack::new(1, 1).unwrap();
        crate::loot::enchant::set_component(&mut stack, component, w.into_inner());
        stack
    }

    #[test]
    fn each_component_answers_for_its_own_use() {
        let (stone, dirt) = (block_named("minecraft:stone").unwrap(), block_named("minecraft:dirt").unwrap());
        let stack = stack(CAN_PLACE_ON, &[("minecraft:stone", false)]);
        assert!(can_place_on_in_adventure(&stack, stone).unwrap());
        assert!(!can_place_on_in_adventure(&stack, dirt).unwrap());
        assert!(!can_break_in_adventure(&stack, stone).unwrap());
        assert!(!can_place_on_in_adventure(&ItemStack::new(1, 1).unwrap(), stone).unwrap());
    }
    #[test]
    fn block_entity_data_is_refused_only_where_it_decides() {
        let [stone, dirt, chest] = ["stone", "dirt", "chest"].map(|name| block_named(&format!("minecraft:{name}")).unwrap());
        let stack = stack(CAN_PLACE_ON, &[("minecraft:chest", true), ("minecraft:stone", true), ("minecraft:dirt", false)]);
        assert!(can_place_on_in_adventure(&stack, chest).is_err());
        // Stone has no block entity, so its data predicate never matches.
        assert!(!can_place_on_in_adventure(&stack, stone).unwrap());
        assert!(can_place_on_in_adventure(&stack, dirt).unwrap());
    }
}
