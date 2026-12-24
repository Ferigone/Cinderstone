//! The `tool` component and the `can_break` component of adventure mode.

use crate::inventory::ItemStack;
use crate::loot::facts::{facts, Kind};
use crate::loot::predicate::{StatePropertiesPredicate, ValueMatcher};
use crate::protocol::Reader;
use anyhow::{bail, ensure, Context, Result};

const TOOL: i32 = 22;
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

/// `ItemStack.canBreakBlockInAdventureMode`. Predicates on block entity data are refused.
pub fn can_break_in_adventure(stack: &ItemStack, state: u32) -> Result<bool> {
    let Some(bytes) = stack.effective_component_bytes(CAN_BREAK) else {
        return Ok(false);
    };
    let block = crate::placement::placement_block_name(state)?;
    let mut reader = Reader::new(bytes);
    for _ in 0..reader.varint()? {
        let blocks = optional(&mut reader, BlockSet::decode)?;
        let properties = optional(&mut reader, state_properties)?;
        if reader.bool()? {
            bail!("can_break predicates on block entity data are not supported");
        }
        let state_matches = properties.map_or(Ok(true), |predicate| predicate.matches(state))?;
        if blocks.is_none_or(|set| set.contains(block)) && state_matches {
            return Ok(true);
        }
    }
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
        .context("can_break state predicate")?;
    Ok(StatePropertiesPredicate { properties })
}
