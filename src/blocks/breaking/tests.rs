//! Differential checks against the unchanged original classes. `tools/block_break_generate.py`
//! describes the scenarios, `tools/block_break_oracle.java` the recording level they run on.

use super::facts::{block_facts, blocks, AfterBreak};
use super::harvest::{harvest, hurt_and_break, DropSource, MINING_EXHAUSTION};
use super::mining::{can_attack_block, Miner, MiningAttributes};
use super::session::{DigAction, DigHost, DigSession};
use super::tool::can_break_in_adventure;
use super::BlockPos;
use crate::inventory::{self, item_name, ItemStack};
use crate::loot::enchant::new_stack;
use crate::loot::host::EquipmentSlot;
use crate::loot::sequences::RandomSequences;
use crate::loot::{LootEntity, LootLevel};
use crate::random::{LegacyRandomSource, RandomSource};
use anyhow::Result;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

fn vectors() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| serde_json::from_str(include_str!("../../../fixtures/block-break-vectors.json")).unwrap())
}

fn default_states() -> &'static BTreeMap<String, u32> {
    static STATES: OnceLock<BTreeMap<String, u32>> = OnceLock::new();
    STATES.get_or_init(|| {
        (0..)
            .map_while(|state| Some((format!("minecraft:{}", inventory::block_state_name(state)?), inventory::block_default_state(state)?)))
            .collect()
    })
}

fn state(value: &Value) -> u32 {
    let name = value.as_str().unwrap_or_else(|| value["name"].as_str().unwrap());
    let properties = value["properties"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect();
    inventory::block_state_with_properties(default_states()[name], &properties).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn wire(value: &Value) -> ItemStack {
    let text = value.as_str().unwrap();
    let bytes: Vec<u8> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect();
    ItemStack::decode_exact(&bytes).unwrap()
}

fn at(value: &Value) -> BlockPos {
    let axis = |i: usize| value[i].as_i64().unwrap() as i32;
    (axis(0), axis(1), axis(2))
}

/// The scripted player: the fields the original reads, with equipment as last detected.
struct Player {
    mode: String,
    position: [f64; 3],
    on_ground: bool,
    eyes_in_water: bool,
    effects: BTreeMap<String, i32>,
    selected: usize,
    items: BTreeMap<usize, ItemStack>,
    attributes: MiningAttributes,
    exhaustion: f32,
}

impl Player {
    fn new() -> Self {
        Self {
            mode: "survival".to_owned(),
            position: [0.5, 64.0, 0.5],
            on_ground: true,
            eyes_in_water: false,
            effects: BTreeMap::new(),
            selected: 0,
            items: BTreeMap::new(),
            attributes: MiningAttributes::default(),
            exhaustion: 0.0,
        }
    }

    fn apply(&mut self, fields: &Value, stacks: &mut impl Iterator<Item = ItemStack>) {
        if let Some(position) = fields["position"].as_array() {
            self.position = [0, 1, 2].map(|i| position[i].as_f64().unwrap());
        }
        self.on_ground = fields["on_ground"].as_bool().unwrap_or(self.on_ground);
        self.eyes_in_water = fields["eyes_in_water"].as_bool().unwrap_or(self.eyes_in_water);
        if let Some(effects) = fields["effects"].as_object() {
            self.effects = effects.iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap() as i32)).collect();
        }
        self.selected = fields["selected"].as_u64().map_or(self.selected, |slot| slot as usize);
        for slot in fields["items"].as_object().into_iter().flatten().map(|(slot, _)| slot.parse().unwrap()) {
            self.items.insert(slot, stacks.next().unwrap());
        }
        if let Some(mode) = fields["mode"].as_str() {
            self.mode = mode.to_owned();
        }
    }

    fn item(&self, slot: usize) -> ItemStack {
        self.items.get(&slot).cloned().unwrap_or_default()
    }

    fn detect_equipment(&mut self) {
        self.attributes = MiningAttributes::from_equipment(&self.item(self.selected), &self.item(39)).unwrap();
    }

    fn with_miner<T>(&self, query: impl FnOnce(Miner) -> T) -> T {
        let effect = |name: &str| self.effects.get(&format!("minecraft:{name}")).copied();
        query(Miner {
            main_hand: &self.item(self.selected),
            attributes: self.attributes,
            haste: effect("haste"),
            conduit_power: effect("conduit_power"),
            mining_fatigue: effect("mining_fatigue"),
            eyes_in_water: self.eyes_in_water,
            on_ground: self.on_ground,
        })
    }
}

impl LootEntity for Player {
    fn type_id(&self) -> crate::loot::Result<String> {
        Ok("minecraft:player".to_owned())
    }
    fn is_on_fire(&self) -> crate::loot::Result<bool> {
        Ok(false)
    }
    fn is_living(&self) -> bool {
        true
    }
    fn equipment(&self, slot: EquipmentSlot) -> crate::loot::Result<ItemStack> {
        Ok(if slot == EquipmentSlot::MainHand { self.item(self.selected) } else { ItemStack::empty() })
    }
}

struct Blocks(HashMap<BlockPos, u32>);

impl LootLevel for Blocks {
    fn is_loaded(&self, _: [i32; 3]) -> crate::loot::Result<bool> {
        Ok(true)
    }
    fn block_state(&self, at: [i32; 3]) -> crate::loot::Result<u32> {
        Ok(self.0.get(&(at[0], at[1], at[2])).copied().unwrap_or(0))
    }
}

/// The recording level of the oracle: it changes single blocks and updates no neighbour.
struct Level {
    player: Player,
    blocks: Blocks,
    protected: HashSet<BlockPos>,
    do_tile_drops: bool,
    random: LegacyRandomSource,
    sequences: RandomSequences,
    events: Vec<Value>,
    last_entity_id: i32,
    /// ID and value of the experience orbs so far.
    orbs: Vec<(i32, i32)>,
}

impl Level {
    fn event(&mut self, event: Value) {
        self.events.push(event);
    }
    fn stat(&mut self, kind: &str, name: &str) {
        self.event(json!(["stat", format!("minecraft:{kind}"), crate::loot::facts::canonical(name), 1]));
    }
}

fn exact(values: [f64; 3]) -> Value {
    json!(values.map(|value| (value.to_bits() as i64).to_string()))
}

impl DigHost for Level {
    fn can_reach(&mut self, at: BlockPos) -> Result<bool> {
        let [x, y, z] = self.player.position;
        let eyes = crate::geometry::Vec3::new(x, y + f64::from(1.62_f32), z);
        let range = if self.is_creative() { 5.0 } else { 4.5 };
        Ok(crate::geometry::can_interact_with_block(eyes, at, range, 1.0))
    }
    fn max_build_height(&self) -> i32 {
        320
    }
    fn may_interact(&mut self, at: BlockPos) -> Result<bool> {
        Ok(!self.protected.contains(&at))
    }
    fn is_creative(&self) -> bool {
        self.player.mode == "creative"
    }
    fn action_restricted(&mut self, at: BlockPos) -> Result<bool> {
        let state = self.block_state(at)?;
        Ok(match self.player.mode.as_str() {
            "spectator" => true,
            "adventure" => !can_break_in_adventure(&self.player.item(self.player.selected), state)?,
            _ => false,
        })
    }
    fn block_state(&mut self, at: BlockPos) -> Result<u32> {
        Ok(self.blocks.0.get(&at).copied().unwrap_or(0))
    }
    fn attack(&mut self, at: BlockPos, state: u32) -> Result<()> {
        if block_facts(state)?.overrides("attack") == Some("RedStoneOreBlock") {
            // The dust particle of every open side takes two coordinates from the level random.
            for (x, y, z) in [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)] {
                if self.block_state((at.0 + x, at.1 + y, at.2 + z))? == 0 {
                    self.random.next_f32();
                    self.random.next_f32();
                }
            }
            let lit = inventory::block_state_with_properties(state, &BTreeMap::from([("lit".to_owned(), "true".to_owned())]))?;
            self.blocks.0.insert(at, lit);
            self.event(json!(["set_block", at, lit, 3]));
        }
        Ok(())
    }
    fn destroy_progress(&mut self, _: BlockPos, state: u32) -> Result<f32> {
        self.player.with_miner(|miner| miner.destroy_progress(state))
    }
    fn destroy_block(&mut self, at: BlockPos) -> Result<bool> {
        let state = self.block_state(at)?;
        let creative = self.is_creative();
        let tool = self.player.item(self.player.selected);
        if !can_attack_block(&tool, creative)? || self.action_restricted(at)? {
            return Ok(false);
        }
        let centre = [at.0, at.1, at.2].map(|axis| f64::from(axis) + 0.5);
        self.event(json!(["level_event", true, 2001, at, state]));
        self.event(json!(["game_event", "minecraft:block_destroy", exact(centre)]));
        let replacement = crate::world_interactions::removed_replacement(state)?;
        let removed = replacement != state;
        if removed {
            self.blocks.0.insert(at, replacement);
            self.event(json!(["set_block", at, replacement, 3]));
        }
        if creative {
            return Ok(true);
        }
        let source = DropSource { at, state, tool, player: Some(&self.player), do_tile_drops: self.do_tile_drops, ..DropSource::default() };
        let result = harvest(source, removed, false, &self.blocks, &mut self.random, &mut self.sequences)?;
        self.player.items.insert(self.player.selected, result.tool);
        if let Some(item) = result.tool_use.broke {
            self.event(json!(["entity_event", 47]));
            self.stat("broken", item_name(item).unwrap());
        }
        if let Some(item) = result.tool_use.used {
            self.stat("used", item_name(item).unwrap());
        }
        if let Some(drops) = result.drops {
            self.stat("mined", &block_facts(state)?.name);
            self.player.exhaustion += MINING_EXHAUSTION;
            for item in drops.items {
                self.last_entity_id += 1;
                let (p, v) = (item.position, item.velocity);
                self.event(json!(["item", hex(&item.stack.encode()), exact([p.x, p.y, p.z]), exact([v.x, v.y, v.z]), 10]));
            }
            if drops.experience > 0 {
                self.award(drops.experience, centre);
            }
        }
        Ok(true)
    }
    fn send_block(&mut self, at: BlockPos) -> Result<()> {
        let state = self.block_state(at)?;
        self.event(json!(["send_block", at, state]));
        Ok(())
    }
    fn show_progress(&mut self, at: BlockPos, stage: i32) -> Result<()> {
        self.event(json!(["progress", 7, at, stage]));
        Ok(())
    }
}

impl Level {
    /// `ExperienceOrb.award`; in Main `NativeMenuExperienceStage` owns it.
    fn award(&mut self, mut amount: i32, centre: [f64; 3]) {
        while amount > 0 {
            let value = crate::experience::experience_value(amount);
            amount -= value;
            let group = self.random.next_bounded_i32(40).unwrap();
            if !self.orbs.iter().any(|(id, held)| (id - group) % 40 == 0 && *held == value) {
                self.last_entity_id += 1;
                self.orbs.push((self.last_entity_id, value));
                self.event(json!(["orb", value, exact(centre)]));
            }
        }
    }
}

#[test]
fn digging_sessions_match_the_original_server() {
    let mut names = HashSet::new();
    for row in vectors()["trace"].as_array().unwrap() {
        let (input, expected) = (&row["in"], &row["out"]);
        let name = input["name"].as_str().unwrap();
        let mut stacks = expected["stacks"].as_array().unwrap().iter().map(wire);
        let mut player = Player::new();
        player.apply(input, &mut stacks);
        player.detect_equipment();
        let mut level = Level {
            player,
            blocks: Blocks(input["blocks"].as_array().unwrap().iter().map(|b| (at(&b[0]), state(&b[1]))).collect()),
            protected: input["protected"].as_array().into_iter().flatten().map(at).collect(),
            do_tile_drops: input["do_tile_drops"].as_bool().unwrap_or(true),
            random: LegacyRandomSource::new(input["seed"].as_i64().unwrap()),
            sequences: RandomSequences::new(input["world_seed"].as_i64().unwrap()),
            events: Vec::new(),
            last_entity_id: 100,
            orbs: Vec::new(),
        };
        let mut session = DigSession::default();
        for (index, step) in input["steps"].as_array().unwrap().iter().enumerate() {
            level.events.clear();
            let action = match step["op"].as_str().unwrap() {
                "tick" => {
                    for _ in 0..step["n"].as_i64().unwrap() {
                        session.tick(&mut level).unwrap();
                        level.player.detect_equipment();
                    }
                    None
                }
                "player" => {
                    level.player.apply(step, &mut stacks);
                    level.blocks.0.extend(step["blocks"].as_array().into_iter().flatten().map(|b| (at(&b[0]), state(&b[1]))));
                    None
                }
                "start" => Some(DigAction::Start),
                "stop" => Some(DigAction::Stop),
                _ => Some(DigAction::Abort),
            };
            if let Some(action) = action {
                session.handle(&mut level, at(&step["pos"]), action).unwrap();
            }
            assert_eq!(Value::from(std::mem::take(&mut level.events)), expected["steps"][index], "{name} step {index} {step}");
        }
        let hotbar: Vec<String> = (0..9).map(|slot| hex(&level.player.item(slot).encode())).collect();
        assert_eq!(json!(hotbar), expected["hotbar"], "{name}");
        assert_eq!(json!(level.player.exhaustion.to_bits()), expected["exhaustion_bits"], "{name}");
        assert_eq!(json!(level.random.next_i64().to_string()), expected["random_next"], "{name}");
        for (id, saved) in expected["sequences"].as_object().unwrap() {
            let (lo, hi) = level.sequences.state(id).unwrap_or_else(|| panic!("{name}: {id} was not used"));
            assert_eq!(json!(format!("{},{}", lo as i64, hi as i64)), *saved, "{name}");
        }
        names.insert(name.split('#').next().unwrap());
    }
    assert!(names.len() > 90, "{}", names.len());
}

/// Speed, progress and drop decision of every block for every tool, compared through one hash
/// per tool. The original hashes the default state of each block in registry order.
#[test]
fn every_block_and_tool_has_the_original_speed() {
    for row in vectors()["speeds"].as_array().unwrap() {
        let item = row["item"].as_str().unwrap();
        let tool = if item == "minecraft:air" { ItemStack::empty() } else { new_stack(item).unwrap() };
        let mut player = Player::new();
        player.items.insert(0, tool);
        let (mut digest, mut correct, mut instant) = (Sha1::new(), 0, 0);
        for block in blocks() {
            let state = default_states()[&block.name];
            let (speed, progress, drops) = player.with_miner(|miner| {
                (miner.destroy_speed(state).unwrap(), miner.destroy_progress(state).unwrap(), miner.has_correct_tool(state).unwrap())
            });
            correct += u32::from(drops);
            instant += u32::from(progress >= 1.0);
            digest.update(format!("{} {} {} {drops}\n", block.name, speed.to_bits() as i32, progress.to_bits() as i32));
        }
        assert_eq!(json!(correct), row["correct"], "{item}");
        assert_eq!(json!(instant), row["instant"], "{item}");
        assert_eq!(json!(hex(&digest.finalize())), row["sha1"], "{item}");
    }
}

#[test]
fn effects_and_surroundings_change_the_speed_like_the_original() {
    for row in vectors()["modifiers"].as_array().unwrap() {
        let expected = &row["out"];
        let mut player = Player::new();
        player.apply(&row["in"], &mut expected["stacks"].as_array().unwrap().iter().map(wire));
        player.detect_equipment();
        let state = state(&row["in"]["block"]);
        let (speed, progress, correct) = player.with_miner(|miner| {
            (miner.destroy_speed(state).unwrap(), miner.destroy_progress(state).unwrap(), miner.has_correct_tool(state).unwrap())
        });
        let bits = |value: f32| json!(value.to_bits() as i32);
        assert_eq!((bits(speed), bits(progress), json!(correct)), (expected["speed_bits"].clone(), expected["progress_bits"].clone(), expected["correct"].clone()), "{}", row["in"]);
    }
}

#[test]
fn durability_draws_and_breaks_like_the_original() {
    for row in vectors()["durability"].as_array().unwrap() {
        let (input, expected) = (&row["in"], &row["out"]);
        let mut stack = wire(&expected["stacks"][0]);
        let mut random = LegacyRandomSource::new(input["seed"].as_i64().unwrap());
        let mut broke = false;
        let damage: Vec<i32> = (0..input["uses"].as_i64().unwrap())
            .map(|_| {
                broke |= hurt_and_break(&mut stack, input["amount"].as_i64().unwrap() as i32, false, &mut random).unwrap().is_some();
                if stack.is_empty() { -1 } else { stack.damage_value().unwrap() }
            })
            .collect();
        assert_eq!(json!(damage), expected["damage"], "{input}");
        assert_eq!(json!(hex(&stack.encode())), expected["stack"], "{input}");
        assert_eq!(json!(broke), expected["broke"], "{input}");
        assert_eq!(json!(random.next_i64().to_string()), expected["random_next"], "{input}");
    }
}

#[test]
fn every_loot_table_and_callback_is_known() {
    let tables = crate::loot::vanilla::vanilla();
    assert_eq!(blocks().len(), 1060);
    for block in blocks() {
        assert_eq!(block_facts(default_states()[&block.name]).unwrap().name, block.name);
        assert!(block.loot_table.as_ref().is_none_or(|table| tables.get(table).is_some()), "{}", block.name);
    }
    let count = |wanted: fn(&AfterBreak) -> bool| blocks().iter().filter(|block| wanted(&block.after_break)).count();
    assert_eq!(count(|a| *a == AfterBreak::Infested), 7);
    assert_eq!(count(|a| *a == AfterBreak::Spawner), 1);
    assert!(count(|a| matches!(a, AfterBreak::Experience { .. })) > 20);
}
