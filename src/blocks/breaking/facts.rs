//! Per-block constants of the original registry (`fixtures/block-break-facts-1.21.json`).

use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// What happens in `spawnAfterBreak`, after the loot of a block has been popped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterBreak {
    Nothing,
    /// `tryDropExperience` with a constant (`min == max`) or uniform amount.
    Experience { min: i32, max: i32 },
    /// `SpawnerBlock`: 15 plus two draws below 15, not affected by enchantments.
    Spawner,
    /// `InfestedBlock`: a silverfish, which has no entity owner yet.
    Infested,
}

#[derive(Clone, Debug)]
pub struct BlockFacts {
    pub name: String,
    /// `BlockState.getDestroySpeed`; -1 means unbreakable. Equal for every state of a block.
    pub hardness: f32,
    /// `requiresCorrectToolForDrops`.
    pub requires_tool: bool,
    pub air: bool,
    /// `Block.getLootTable`, or `None` for `BuiltInLootTables.EMPTY`.
    pub loot_table: Option<String>,
    pub after_break: AfterBreak,
    /// `GameMasterBlock`: command, structure and jigsaw blocks.
    pub game_master: bool,
    pub block_entity: bool,
    /// Destroy callbacks whose class replaces the `Block` implementation: method to class.
    pub overrides: BTreeMap<String, String>,
}

impl BlockFacts {
    pub fn overrides(&self, method: &str) -> Option<&str> {
        self.overrides.get(method).map(String::as_str)
    }

    fn parse(row: &Value) -> Result<Self> {
        let name = row["name"].as_str().context("block name")?.to_owned();
        let flag = |key: &str| row[key].as_bool().unwrap_or(false);
        let loot_table = match row.get("loot_table") {
            Some(table) => table.as_str().map(str::to_owned),
            None => Some(name.replacen(':', ":blocks/", 1)),
        };
        let overrides: BTreeMap<String, String> = match row.get("overrides") {
            Some(map) => serde_json::from_value(map.clone())?,
            None => BTreeMap::new(),
        };
        let experience = |value: i32| AfterBreak::Experience { min: value, max: value };
        let after_break = match (row.get("experience"), overrides.get("spawnAfterBreak").map(String::as_str)) {
            (Some(range), None) => AfterBreak::Experience {
                min: range[0].as_i64().context("experience minimum")? as i32,
                max: range[1].as_i64().context("experience maximum")? as i32,
            },
            (None, None) => AfterBreak::Nothing,
            (None, Some("RedStoneOreBlock")) => AfterBreak::Experience { min: 1, max: 5 },
            (None, Some("SculkCatalystBlock" | "SculkSensorBlock" | "SculkShriekerBlock")) => experience(5),
            (None, Some("SpawnerBlock")) => AfterBreak::Spawner,
            (None, Some("InfestedBlock")) => AfterBreak::Infested,
            (_, other) => anyhow::bail!("{name}: unknown spawnAfterBreak of {other:?}"),
        };
        Ok(Self {
            hardness: row["hardness"].as_f64().context("hardness")? as f32,
            requires_tool: flag("requires_tool"),
            air: flag("air"),
            game_master: flag("game_master"),
            block_entity: flag("block_entity"),
            name,
            loot_table,
            after_break,
            overrides,
        })
    }
}

struct Catalog {
    blocks: Vec<BlockFacts>,
    index: HashMap<String, usize>,
    /// Item to the class that overrides `Item.canAttackBlock`.
    refuses_attack: HashMap<String, String>,
}

fn catalog() -> &'static Catalog {
    static DATA: OnceLock<Catalog> = OnceLock::new();
    DATA.get_or_init(|| {
        let document: Value = serde_json::from_str(include_str!("../../../fixtures/block-break-facts-1.21.json"))
            .expect("captured block break facts");
        let blocks: Vec<_> = document["blocks"]
            .as_array()
            .expect("block rows")
            .iter()
            .map(|row| BlockFacts::parse(row).expect("known block row"))
            .collect();
        let refuses_attack = document["items"]
            .as_object()
            .expect("item rows")
            .iter()
            .filter_map(|(item, row)| Some((item.clone(), row["canAttackBlock"].as_str()?.to_owned())))
            .collect();
        Catalog {
            index: blocks.iter().enumerate().map(|(i, b)| (b.name.clone(), i)).collect(),
            blocks,
            refuses_attack,
        }
    })
}

/// Every block in registry order.
pub fn blocks() -> &'static [BlockFacts] {
    &catalog().blocks
}

/// Facts of the block a global state ID belongs to.
pub fn block_facts(state: u32) -> Result<&'static BlockFacts> {
    let name = crate::placement::placement_block_name(state)?;
    let data = catalog();
    data.index
        .get(name)
        .map(|index| &data.blocks[*index])
        .with_context(|| format!("no break facts for {name}"))
}

/// Class that overrides `Item.canAttackBlock` (`SwordItem`, `MaceItem`, `TridentItem`,
/// `DebugStickItem`), if any.
pub fn attack_restriction(item: &str) -> Option<&'static str> {
    catalog().refuses_attack.get(item).map(String::as_str)
}
