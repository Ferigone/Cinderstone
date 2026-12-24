// SPDX-License-Identifier: GPL-2.0-only
//! Breaking blocks: Main's side of `ServerPlayerGameMode`.
//!
//! `DigSession` owns the timing and `blocks::breaking::harvest` the tool wear,
//! loot and experience. This file gives them the native world and players.
//!
//! One break is one transaction. The removal, the contents of a container, the
//! drops of neighbours that lose their support and the block's own loot are
//! staged in the order of the original server on copies of the world, the level
//! random, the loot sequences and the entity counter. An error before the
//! commit refuses the break: nothing changed, and the client gets its block
//! back. Such refusals are logged as `block_break_refused`.
//!
//! One difference in the order remains. The original runs `neighborChanged` of
//! the removal before the tool wear and the loot, here it runs after the whole
//! break. So when a door, trapdoor or gate moves because its signal was mined,
//! the pitch of its sound is drawn after those and not before them.
use super::*;
use crate::main_container_loot::PlayerLoot;
use mc121_rust::{
    blocks::breaking::{
        facts::{block_facts, BlockFacts},
        harvest::{drop_resources, harvest, DropSource, Drops, Harvest, MINING_EXHAUSTION},
        mining::{can_attack_block, has_correct_tool, Miner, MiningAttributes},
        session::{DigAction, DigHost, DigSession},
        tool::can_break_in_adventure,
        BlockPos,
    },
    container_drops,
    equipment::EquipmentSlot,
    loot::{self, enchant::item_enchantment_level, facts::canonical, LootBlockEntity, LootLevel},
    native_block_entities::{self, ContainerRemovalSnapshot, FurnaceRemovalSnapshot, FurnaceViewerRetention},
    player_stats::{stat_key, StatKey},
    runtime_entities::{ExperienceOrbRegistration, NativeEntityAddition, NativeEntityBatchEvent},
    runtime_entity_index::{EntityKind, RuntimeEntityIndex},
    world_interactions::{self, InteractionEvent, RuntimeInteractionWorld},
};

/// `spawn-protection` for a server without the property.
pub(super) const DEFAULT_SPAWN_PROTECTION: i32 = 16;

fn centre(at: BlockPos) -> Vec3 {
    Vec3::new(f64::from(at.0) + 0.5, f64::from(at.1) + 0.5, f64::from(at.2) + 0.5)
}

/// The world as the loot of one event sees it: the staged writes so far.
struct StagedLevel<'a> {
    world: &'a world::FlatWorld,
    written: BTreeMap<BlockPos, u32>,
}
impl LootLevel for StagedLevel<'_> {
    fn is_loaded(&self, _: [i32; 3]) -> loot::Result<bool> {
        Ok(true)
    }
    fn block_state(&self, at: [i32; 3]) -> loot::Result<u32> {
        let at = (at[0], at[1], at[2]);
        Ok(self.written.get(&at).copied().unwrap_or_else(|| self.world.block(at.0, at.1, at.2)))
    }
}

/// New entities in creation order, with copies of every owner they draw from.
pub(super) struct StagedDrops {
    pub(super) next_id: i32,
    pub(super) level_random: LegacyRandomSource,
    index: RuntimeEntityIndex,
    experience: main_experience::NativeMenuExperienceStage,
    additions: Vec<NativeEntityAddition>,
    /// For each experience award the ordinals its orbs take in `additions`.
    awards: Vec<std::ops::Range<usize>>,
}
impl StagedDrops {
    pub(super) fn new(players: &mut LivePlayers, next_id: i32) -> Result<Self> {
        Ok(Self {
            next_id,
            level_random: players.item_runtime.world_random_mut().clone(),
            index: players.item_runtime.prepare_experience_index()?,
            experience: main_experience::NativeMenuExperienceStage::new(players)?,
            additions: Vec::new(),
            awards: Vec::new(),
        })
    }
    pub(super) fn item(&mut self, players: &LivePlayers, state: ItemState, random: LegacyRandomSource) -> Result<()> {
        state.validate()?;
        self.index.register(state.entity_id, EntityKind::Item, state.position_vec(), false,
            |chunk| players.item_runtime.experience_chunk_visibility(chunk))?;
        self.additions.push(NativeEntityAddition::Item(state, random));
        Ok(())
    }
    /// `ExperienceOrb.award`.
    pub(super) fn award(&mut self, players: &LivePlayers, at: Vec3, amount: i32) -> Result<()> {
        if amount <= 0 {
            return Ok(());
        }
        self.experience.award(players, amount, at, &mut self.next_id, &mut self.index, &mut self.level_random)?;
        let start = self.additions.len();
        for state in self.experience.awards().last().context("staged award missing")?.registration_states() {
            self.additions.push(NativeEntityAddition::ExperienceOrb(ExperienceOrbRegistration::from_state(state)?));
        }
        self.awards.push(start..self.additions.len());
        Ok(())
    }
    /// The result of `Block.dropResources`.
    fn drops(&mut self, players: &LivePlayers, at: BlockPos, drops: Drops) -> Result<()> {
        for drop in drops.items {
            let id = self.next_id;
            self.next_id = id.checked_add(1).context("entity ID space exhausted")?;
            let (state, random) = drop.into_entity(id, random_seed::create_random()?)?;
            self.item(players, state, random)?;
        }
        self.award(players, centre(at), drops.experience)
    }
    /// Give the staged entities to the level. `Err` means nothing has changed.
    pub(super) fn commit(self, server: &Server, players: &mut LivePlayers, first_id: i32) -> Result<()> {
        let LivePlayers { item_runtime, experience_runtime, .. } = players;
        let entities = item_runtime.prepare_native_entities(self.additions)?;
        ensure!(server.entities.compare_exchange(first_id, self.next_id, Ordering::AcqRel, Ordering::Acquire).is_ok(),
            "another entity was created meanwhile");
        commit_entities(entities, self.level_random, self.awards, self.experience, experience_runtime, &server.entity_events);
        Ok(())
    }
}

/// Register the entities in order. An experience award is complete once the
/// level holds the last of its orbs.
fn commit_entities(entities: mc121_rust::runtime_entities::PreparedNativeEntityBatch<'_>, level_random: LegacyRandomSource,
    awards: Vec<std::ops::Range<usize>>, experience: main_experience::NativeMenuExperienceStage,
    experience_runtime: &mut main_experience::MainExperienceRuntime, events: &broadcast::Sender<PlayerEvent>) {
    let mut awards: std::collections::VecDeque<_> = awards.into_iter().zip(experience.into_awards()).collect();
    entities.commit_with_world_random_ordered(level_random, |event, _| {
        let done = match event {
            NativeEntityBatchEvent::Before { ordinal } => ordinal,
            NativeEntityBatchEvent::Complete { len } => len,
            NativeEntityBatchEvent::Registered { handle, kind, .. } => {
                if kind == EntityKind::ExperienceOrb {
                    awards.front_mut().expect("staged award of this orb").1
                        .attach_registered(handle.id, handle).expect("staged orb handle");
                }
                return;
            }
        };
        while awards.front().is_some_and(|(range, _)| range.end <= done) {
            let (_, award) = awards.pop_front().expect("checked front");
            award.commit_registered_parts(experience_runtime, events).expect("staged experience award");
        }
    });
}

/// A block entity whose contents leave with the block.
enum Contents {
    Nothing,
    Container(ContainerRemovalSnapshot),
    Furnace {
        snapshot: FurnaceRemovalSnapshot,
        retention: FurnaceViewerRetention,
        retired: main_furnaces::PreparedFurnaceMenuRetirement,
    },
}
impl Contents {
    fn block_entity(&self) -> Option<&dyn LootBlockEntity> {
        match self {
            Self::Nothing => None,
            Self::Container(snapshot) => Some(snapshot),
            Self::Furnace { snapshot, .. } => Some(snapshot),
        }
    }
}

/// `Block.dropResources` alone, without the callbacks of a player's break.
fn require_loot_owner(block: &BlockFacts) -> Result<()> {
    ensure!(!block.block_entity, "{} has a block entity without a native owner", block.name);
    Ok(())
}

/// Callbacks of a broken block that have no owner here. They are refused rather
/// than skipped: each would drop, spawn or change something.
fn require_owned_callbacks(block: &BlockFacts, contents: &Contents) -> Result<()> {
    ensure!(!block.block_entity || !matches!(contents, Contents::Nothing),
        "{} has a block entity without a native owner", block.name);
    for (method, owned) in [
        ("playerWillDestroy", &["DoorBlock", "BaseFireBlock"][..]),
        ("playerDestroy", &["IceBlock"][..]),
        ("destroy", &[][..]),
        ("getDrops", &["LiquidBlock"][..]),
    ] {
        if let Some(class) = block.overrides(method) {
            ensure!(owned.contains(&class), "{} needs {class}.{method}", block.name);
        }
    }
    Ok(())
}

/// `ServerPlayerGameMode` of one player for the duration of one packet or tick.
struct MainDigHost<'a> {
    server: &'a Server,
    world: &'a mut WorldBackend,
    players: &'a mut LivePlayers,
    id: i32,
    now: i64,
    border: CollisionBorder,
    broken: bool,
}

impl MainDigHost<'_> {
    fn player(&self) -> Result<&PlayerState> {
        self.players.registry.get(self.id).context("digging player missing")
    }
    fn held(&self) -> Result<ItemStack> {
        Ok(self.players.containers.get(&self.id).context("digging inventory missing")?
            .read(|menu| menu.inventory.selected_stack(0).cloned())??)
    }
    fn send(&self, recipients: Vec<i32>, packet: Packet) {
        if !recipients.is_empty() {
            let _ = self.server.entity_events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(recipients),
                packets: Arc::new(vec![packet]),
            });
        }
    }
    /// Players closer than `radius` to the block, as `PlayerList.broadcast` measures it.
    fn near(&self, at: BlockPos, radius: f64, except: Option<i32>) -> Vec<i32> {
        self.players.registry.snapshot().into_iter()
            .filter(|player| {
                let dx = f64::from(at.0) - player.position.x;
                let dy = f64::from(at.1) - player.position.y;
                let dz = f64::from(at.2) - player.position.z;
                Some(player.entity_id) != except && dx * dx + dy * dy + dz * dz < radius * radius
            })
            .map(|player| player.entity_id)
            .collect()
    }

    /// The block entity of the target, if its class has a native owner.
    fn contents(&self, at: BlockPos, state: u32, replacement: u32) -> Result<Contents> {
        let WorldBackend::Fixture(flat) = &*self.world else { bail!("imported worlds are read-only") };
        let owners = flat.native_block_entities();
        if native_block_entities::furnace_kind(state).is_some() {
            let snapshot = owners.prepare_furnace_removal(at, state, replacement)?
                .context("furnace removal keeps the block")?;
            // Open menus keep the removed object until their next validity check.
            let viewers = self.players.furnaces.viewer_ids_for_owner(snapshot.owner_key());
            let retention = owners.prepare_furnace_viewer_retention(&snapshot, &viewers)?;
            let retired = self.players.furnaces.prepare_removal_retirement(&snapshot, &retention)?;
            return Ok(Contents::Furnace { snapshot, retention, retired });
        }
        let Some(kind) = native_block_entities::container_kind(state) else { return Ok(Contents::Nothing) };
        ensure!(kind != native_block_entities::ContainerKind::Barrel
            || inventory::block_state_property(state, "open").as_deref() == Some("false"),
            "removing an open barrel is not supported");
        // A spectator's menu is not in the opener counter.
        ensure!(!self.players.native_containers.has_menu_at(at), "the container is open");
        Ok(Contents::Container(owners.prepare_container_removal(at, state, replacement)?
            .context("container removal keeps the block")?))
    }

    /// `Block.dropResources` for the neighbours that `events` detach, each
    /// against the world of its own moment.
    fn resolve_detached(&self, events: &[InteractionEvent], level: &mut StagedLevel, do_tile_drops: bool,
        staged: &mut StagedDrops, sequences: &mut loot::sequences::RandomSequences) -> Result<()> {
        for event in events {
            match event {
                InteractionEvent::Write { position, state, .. } => { level.written.insert(*position, *state); }
                InteractionEvent::DropResources { position, state } => {
                    require_loot_owner(block_facts(*state)?)?;
                    let source = DropSource { at: *position, state: *state, do_tile_drops, ..DropSource::default() };
                    let drops = drop_resources(source, level, &mut staged.level_random, sequences)?;
                    staged.drops(self.players, *position, drops)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `ServerPlayerGameMode.destroyBlock` after its permission checks.
    /// `Err` means that nothing has changed.
    fn try_destroy(&mut self, at: BlockPos, state: u32) -> Result<()> {
        ensure!(!self.server.shutting_down.load(Ordering::Acquire), "the server is stopping");
        let actor = self.player()?.clone();
        let creative = actor.gamemode == 1;
        let tool = self.held()?;
        let block = block_facts(state)?;
        self.players.gameplay.require_supported_floor()?;
        self.players.entity_source.as_ref().context("native edit source is absent")?
            .require_owned_callback_world(self.world)?;
        let replacement = world_interactions::removed_replacement(state)?;
        let contents = self.contents(at, state, replacement)?;
        require_owned_callbacks(block, &contents)?;
        let correct_tool = has_correct_tool(&tool, state)?;

        // Block.playerWillDestroy. A door's lower half goes first when it would
        // otherwise drop without having been mined correctly.
        let fire = block.overrides("spawnDestroyParticles") == Some("BaseFireBlock");
        let mut edits = Vec::new();
        let mut own_events = Vec::new();
        let below = (at.0, at.1 - 1, at.2);
        let below_state = self.world.block(below.0, below.1, below.2)?;
        let property = |state, name: &str| inventory::block_state_property(state, name);
        if block.overrides("playerWillDestroy") == Some("DoorBlock")
            && (creative || !correct_tool)
            && property(state, "half").as_deref() == Some("upper")
            && block_facts(below_state)?.name == block.name
            && property(below_state, "half").as_deref() == Some("lower")
        {
            edits.push((below, world_interactions::removed_replacement(below_state)?, 35));
            own_events.push(mc121_rust::item_effects::level_event_packet(2001, below, below_state as i32, false));
        }
        own_events.push(if fire {
            mc121_rust::item_effects::level_event_packet(1009, at, 0, false)
        } else {
            mc121_rust::item_effects::level_event_packet(2001, at, state as i32, false)
        });
        let own_edit = edits.len();
        edits.push((at, replacement, 3));
        // IceBlock.playerDestroy, reached only by a player outside creative mode.
        let melts = !creative
            && block.overrides("playerDestroy") == Some("IceBlock")
            && item_enchantment_level(&tool, "minecraft:silk_touch")? == 0
            && (mc121_rust::lighting::state_properties(below_state)?.blocks_motion()
                || matches!(block_facts(below_state)?.name.as_str(),
                    "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"));
        if melts {
            let water = placement::block_named("minecraft:water")?;
            edits.push((at, water, 3));
        }

        // BLOCK_DESTROY. The native world has no listener, which this certifies.
        let radius = world_interactions::game_event_radius("minecraft:block_destroy")?;
        let region = self.players.chunk_runtime.certify_current_query_region(
            self.world, &mut self.players.chunk_transports, &self.server.entity_events, self.now,
            ((at.0 - radius).div_euclid(16), (at.2 - radius).div_euclid(16)),
            ((at.0 + radius).div_euclid(16), (at.2 + radius).div_euclid(16)),
        )?;
        let mut frame = self.players.gameplay.frame_current(&self.players.registry, &self.players.chunk_runtime.manager, true, region);
        mc121_rust::game_event_context::post_to_empty_registries(&mut frame,
            mc121_rust::game_event_context::GameEventPost { position: centre(at), notification_radius: radius })?;
        drop(frame);

        // Level.removeBlock on a copy whose container is already empty.
        let WorldBackend::Fixture(before) = &*self.world else { bail!("imported worlds are read-only") };
        let mut drained = before.clone();
        match &contents {
            Contents::Nothing => {}
            Contents::Container(snapshot) => drained.native_block_entities_mut().drain_container_removal(snapshot)?,
            Contents::Furnace { snapshot, retention, .. } =>
                drained.native_block_entities_mut().drain_furnace_removal_retaining_viewers(snapshot, retention)?,
        }
        let mut final_world = WorldBackend::Fixture(drained);
        let powder_owner = self.players.block_runtime.concrete_powder_owner()?.clone();
        let (mut plan, ends, powder_used) = {
            let mut base = RuntimeInteractionWorld::new(&mut final_world, world::MIN_Y, world::MAX_Y + 1, self.border,
                |_, _| bail!("breaking a block places nothing"))?;
            let mut query = main_concrete_powder_placement::PowderPlanningWorld::for_edit(&mut base, &powder_owner);
            let (plan, ends) = world_interactions::plan_edits(&edits, &mut query)?;
            let powder_used = query.used_powder();
            (plan, ends, powder_used)
        };
        let removed = ends[own_edit].0;

        // Everything that draws from Level.random, in the original's order.
        let first_id = self.server.entities.load(Ordering::Acquire);
        let mut staged = StagedDrops::new(self.players, first_id)?;
        let mut sequences = self.players.random_sequences.clone().context("loot sequences unavailable")?;
        let do_tile_drops = self.players.world_context.rules.boolean("doTileDrops").context("doTileDrops missing")?;
        let math = self.players.math_random.as_ref().context("Math.random owner missing")?.clone();
        let mut math_random = math.with_random(|random| Ok(random.clone()))?;
        let mut slots = match &contents {
            Contents::Nothing => Vec::new(),
            Contents::Container(_) => {
                // Removal has no player, so an unresolved loot table rolls without luck.
                let mut owners = before.native_block_entities().clone();
                let mut optional = Some(sequences);
                owners.unpack_loot_table(at, None, &mut optional, &mut staged.level_random)?;
                sequences = optional.context("loot sequences unavailable")?;
                owners.entry(at)?.image.slots.to_vec()
            }
            Contents::Furnace { snapshot, .. } => snapshot.slots().to_vec(),
        };
        if !matches!(contents, Contents::Nothing) {
            let corner = Vec3::new(f64::from(at.0), f64::from(at.1), f64::from(at.2));
            let entries = container_drops::drop_contents_with_factory(corner, &mut slots, &mut staged.level_random,
                &mut staged.next_id, || random_seed::create_random().map_err(anyhow::Error::from))?;
            for (state, random) in entries {
                staged.item(self.players, state, random)?;
            }
        }
        if let Contents::Furnace { snapshot, .. } = &contents {
            for reward in snapshot.pending_recipe_rewards()? {
                let amount = mc121_rust::experience::recipe_experience(reward.count, reward.experience,
                    || Ok(math_random.next_f64()))?;
                staged.award(self.players, centre(at), amount)?;
            }
        }
        let mut level = StagedLevel { world: before, written: BTreeMap::new() };
        let own_end = ends[own_edit].1;
        self.resolve_detached(&plan.events[..own_end], &mut level, do_tile_drops, &mut staged, &mut sequences)?;
        let mut harvested = None;
        if !creative {
            let container = self.players.containers.get(&self.id).context("digging inventory missing")?;
            let looter = container.read(|menu| PlayerLoot::new(&actor, &menu.inventory))??;
            let source = DropSource {
                at, state, tool: tool.clone(), player: Some(&looter), block_entity: contents.block_entity(),
                do_tile_drops, ..DropSource::default()
            };
            let mut result = harvest(source, removed, false, &level, &mut staged.level_random, &mut sequences)?;
            if let Some(drops) = result.drops.as_mut() {
                staged.drops(self.players, at, std::mem::take(drops))?;
            }
            harvested = Some(result);
        }
        self.resolve_detached(&plan.events[own_end..], &mut level, do_tile_drops, &mut staged, &mut sequences)?;
        // Each of them has its items now.
        plan.events.retain(|event| !matches!(event, InteractionEvent::DropResources { .. }));

        if powder_used {
            main_concrete_powder_placement::require_player_commit(&mut final_world, &plan)?;
        }
        let mut changes = main_world_interactions::commit_fixture_plan(&mut final_world, &plan)?
            .context("breaking requires the native world")?;
        let source = if !removed && changes.is_empty() {
            None
        } else {
            Some(match &contents {
                Contents::Nothing => self.players.prepare_required_native_source_edit(self.world, &plan)?,
                Contents::Container(_) => {
                    self.server.notify_native_container_changed_locked(&mut final_world, self.players, at)?;
                    self.players.prepare_required_native_container_removal_source_edit(self.world, at, &plan)?
                }
                Contents::Furnace { retention, .. } => {
                    self.server.notify_native_furnace_changed_locked(&mut final_world, self.players, at)?;
                    self.players.prepare_required_native_furnace_removal_source_edit(self.world, at, &plan, retention)?
                }
            })
        };
        self.players.world_interactions.can_append(plan.events.len())?;
        let near = self.near(at, 64., (!fire).then_some(self.id));
        let container = self.players.containers.get(&self.id).context("digging inventory missing")?.clone();
        ensure!(self.players.player_lifecycle.contains_key(&actor.profile.uuid), "digging lifecycle missing");

        // The last steps that can fail, then the commit.
        let StagedDrops { next_id, level_random, experience, additions, awards, .. } = staged;
        let LivePlayers { item_runtime, experience_runtime, .. } = &mut *self.players;
        let entities = item_runtime.prepare_native_entities(additions)?;
        ensure!(self.server.entities.compare_exchange(first_id, next_id, Ordering::AcqRel, Ordering::Acquire).is_ok(),
            "another entity was created during the break");
        if let Some(result) = &harvested {
            container.transact(|menu| {
                ensure!(menu.inventory.selected_stack(0)? == &tool, "the held stack changed during the break");
                // The menu phase of the level tick sends the slot.
                menu.set_hand_stack(0, result.tool.clone())?;
                Ok(((), vec![]))
            })?;
        }

        *self.world = final_world;
        let events = &self.server.entity_events;
        if !near.is_empty() {
            let _ = events.send(PlayerEvent::WorldAudience { recipients: Arc::new(near), packets: Arc::new(own_events) });
        }
        commit_entities(entities, level_random, awards, experience, experience_runtime, events);
        math.with_random(|random| { *random = math_random; Ok(()) }).expect("staged Math.random");
        self.players.random_sequences = Some(sequences);
        if let Contents::Furnace { retired, .. } = contents {
            self.players.furnaces.commit_removal_retirement(retired);
        }
        self.players.random_block_ticks.observe_loaded(&plan).expect("known block states");
        self.players.observe_native_source_edit(self.world, source, !changes.is_empty()).expect("staged source edit");
        for change in &changes {
            if let WorldUpdate::Block(block) = change {
                let at = (block.x, block.y, block.z);
                self.players.gameplay.observe_block_change(at, block.state).expect("staged block facts");
                self.players.chunk_runtime.invalidate_block_lighting(at).expect("staged lighting owner");
            }
        }
        self.players.world_interactions.append_from_player(self.id, actor.position, plan.events);
        if native_block_entities::container_kind(state).is_some() || native_block_entities::furnace_kind(state).is_some() {
            // Its onRemove has already run above.
            self.players.world_interactions.mark_redstone_primary(at, state, replacement);
        }
        match self.players.chunk_runtime.settle_lighting(self.world) {
            Ok(light) => changes.extend(light),
            // The light work stays pending in its owner; the break is complete.
            Err(error) => eprintln!("{}", json!({"event":"block_break_lighting_pending","position":at,"reason":format!("{error:#}")})),
        }
        self.server.publish_blocks(changes);
        if let Some(result) = harvested {
            self.finish_harvest(&actor, block, result);
        }
        Ok(())
    }

    /// Entity event, statistics and hunger. A statistics owner without support
    /// for this world cannot undo the break.
    fn finish_harvest(&mut self, actor: &PlayerState, block: &BlockFacts, result: Harvest) {
        let (id, uuid) = (self.id, actor.profile.uuid);
        let mut stats: Vec<Option<StatKey>> = Vec::new();
        let item = |id: i32| inventory::item_name(id).map(canonical);
        if let Some(broke) = result.tool_use.broke {
            let packet = main_player_damage::entity_event(id, 47);
            if let Err(error) = self.players.broadcast_from(id, packet, &self.server.entity_events) {
                eprintln!("{}", json!({"event":"broken_tool_unannounced","entity_id":id,"reason":format!("{error:#}")}));
            }
            stats.push(item(broke).and_then(|name| stat_key("minecraft:broken", &name)));
        }
        if let Some(used) = result.tool_use.used {
            stats.push(item(used).and_then(|name| stat_key("minecraft:used", &name)));
        }
        if result.drops.is_some() {
            stats.push(stat_key("minecraft:mined", &block.name));
            if let Some(lifecycle) = self.players.player_lifecycle.get_mut(&uuid) {
                main_player_food::cause_exhaustion(lifecycle, MINING_EXHAUSTION);
            }
        }
        for key in stats {
            let awarded = key.context("statistic name missing")
                .and_then(|key| self.players.gameplay.award_player_stat(id, uuid, key, 1));
            if let Err(error) = awarded {
                eprintln!("{}", json!({"event":"mining_statistic_unsupported","entity_id":id,"reason":format!("{error:#}")}));
            }
        }
    }
}

impl DigHost for MainDigHost<'_> {
    fn can_reach(&mut self, at: BlockPos) -> Result<bool> {
        let player = self.player()?;
        Ok(can_reach_block(player.position, player.metadata, player.gamemode, at))
    }
    fn max_build_height(&self) -> i32 {
        world::MAX_Y + 1
    }
    fn may_interact(&mut self, at: BlockPos) -> Result<bool> {
        let uuid = self.player()?.profile.uuid;
        self.server.may_interact(uuid, at, self.border)
    }
    fn is_creative(&self) -> bool {
        self.player().is_ok_and(|player| player.gamemode == 1)
    }
    fn action_restricted(&mut self, at: BlockPos) -> Result<bool> {
        Ok(match self.player()?.gamemode {
            0 | 1 => false,
            2 => !can_break_in_adventure(&self.held()?, self.block_state(at)?)?,
            _ => true,
        })
    }
    fn block_state(&mut self, at: BlockPos) -> Result<u32> {
        if !(world::MIN_Y..=world::MAX_Y).contains(&at.1) { return Ok(0); }
        self.world.block(at.0, at.1, at.2)
    }
    fn attack(&mut self, at: BlockPos, state: u32) -> Result<()> {
        // EnchantmentHelper.onHitBlock: Channeling, its only vanilla effect,
        // needs a trident entity. Redstone ore cannot be placed yet:
        // `supports_block_callbacks` refuses its stepOn.
        if let Some(class) = block_facts(state)?.overrides("attack") {
            eprintln!("{}", json!({"event":"block_attack_unsupported","position":at,"class":class}));
        }
        Ok(())
    }
    fn destroy_progress(&mut self, _: BlockPos, state: u32) -> Result<f32> {
        let tool = self.held()?;
        let player = self.player()?;
        let physical = self.players.player_motion_runtime.physical(self.id).context("digging body missing")?;
        Miner {
            main_hand: &tool,
            // Enchantment modifiers follow the last equipment update; the tool is live.
            attributes: MiningAttributes::from_equipment(
                player.equipment.get(EquipmentSlot::MainHand), player.equipment.get(EquipmentSlot::Head))?,
            // The admitted player profile has no status effects.
            haste: None,
            conduit_power: None,
            mining_fatigue: None,
            eyes_in_water: physical.fluid_on_eyes & mc121_rust::entity_base::FluidTag::Water.mask() != 0,
            on_ground: physical.position.on_ground,
        }.destroy_progress(state)
    }
    fn destroy_block(&mut self, at: BlockPos) -> Result<bool> {
        let refused = |error: anyhow::Error, id: i32| {
            eprintln!("{}", json!({"event":"block_break_refused","entity_id":id,"position":at,"reason":format!("{error:#}")}));
            false
        };
        let state = self.block_state(at)?;
        let allowed = (|| {
            let block = block_facts(state)?;
            ensure!(block.overrides("attack") != Some("DragonEggBlock"), "a dragon egg teleports instead of breaking");
            // GameMasterBlock needs canUseGameMasterBlocks; none has a native owner.
            Ok(!block.game_master
                && can_attack_block(&self.held()?, self.is_creative())?
                && !self.action_restricted(at)?)
        })();
        match allowed {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(error) => return Ok(refused(error, self.id)),
        }
        match self.try_destroy(at, state) {
            Ok(()) => { self.broken = true; Ok(true) }
            Err(error) => Ok(refused(error, self.id)),
        }
    }
    fn send_block(&mut self, at: BlockPos) -> Result<()> {
        if !(world::MIN_Y..=world::MAX_Y).contains(&at.1) { return Ok(()); }
        let state = self.block_state(at)?;
        self.send(vec![self.id], Packet { id: 0x09, payload: world::block_update_payload(at.0, at.1, at.2, state) });
        Ok(())
    }
    fn show_progress(&mut self, at: BlockPos, stage: i32) -> Result<()> {
        let packet = Packet {
            id: 0x06,
            payload: encoded(|w| { w.varint(self.id).i64(pack_position(at.0, at.1, at.2)).u8(stage as u8); }),
        };
        self.send(self.near(at, 32., Some(self.id)), packet);
        Ok(())
    }
}

/// `Block.dropResources` of a block that a level tick removes. Drops without an
/// owner are reported and lost: the tick goes on.
pub(super) fn detached_drops(world: &WorldBackend, at: BlockPos, state: u32, do_tile_drops: bool,
    random: &mut LegacyRandomSource, sequences: &mut loot::sequences::RandomSequences) -> Drops {
    let mut roll = || -> Result<Drops> {
        let WorldBackend::Fixture(flat) = world else { bail!("imported worlds are read-only") };
        require_loot_owner(block_facts(state)?)?;
        let level = StagedLevel { world: flat, written: BTreeMap::new() };
        let source = DropSource { at, state, do_tile_drops, ..DropSource::default() };
        Ok(drop_resources(source, &level, random, sequences)?)
    };
    roll().unwrap_or_else(|error| {
        main_world_interactions::report_once("block_drops_unavailable", &format!("{error:#}"));
        Drops::default()
    })
}

/// The levels of Efficiency in the main hand and Aqua Affinity on the head.
pub(super) fn mining_attributes(equipment: &mc121_rust::equipment::PlayerEquipment) -> Result<(i32, i32)> {
    let level = |slot, name| item_enchantment_level(equipment.get(slot), name);
    Ok((level(EquipmentSlot::MainHand, "minecraft:efficiency")?, level(EquipmentSlot::Head, "minecraft:aqua_affinity")?))
}

/// What `ServerEntity.sendDirtyEntityData` tells a player about the attributes
/// that its own digging prediction reads. The copies that other clients would
/// get are not sent: nothing there reads them.
pub(super) fn mining_attributes_packet(id: i32, (efficiency, aqua_affinity): (i32, i32)) -> Result<Packet> {
    let (efficiency, aqua_affinity) = (f64::from(efficiency), f64::from(aqua_affinity));
    let base = MiningAttributes::default();
    let mut w = Writer::new();
    w.varint(id).varint(2);
    for (attribute, base, modifier) in [
        ("minecraft:player.mining_efficiency", base.mining_efficiency, (efficiency > 0.)
            .then_some(("minecraft:enchantment.efficiency/mainhand", efficiency * efficiency + 1., 0))),
        ("minecraft:player.submerged_mining_speed", base.submerged_mining_speed, (aqua_affinity > 0.)
            .then_some(("minecraft:enchantment.aqua_affinity/head", 4. * aqua_affinity, 2))),
    ] {
        let attribute = main_player_motion_hooks::effects::ATTRIBUTE_KEYS.iter().position(|key| *key == attribute)
            .context("unknown attribute")?;
        w.varint(attribute as i32).f64(base).varint(i32::from(modifier.is_some()));
        if let Some((key, amount, operation)) = modifier {
            w.string(key).f64(amount).varint(operation);
        }
    }
    Ok(Packet { id: 0x75, payload: w.into_inner() })
}

impl Server {
    /// `Level.mayInteract`: spawn protection, then the world border.
    pub(super) fn may_interact(&self, uuid: [u8; 16], at: BlockPos, border: CollisionBorder) -> Result<bool> {
        let protected = self.administration.read().map_err(|_| anyhow!("administration poisoned"))?
            .spawn_protection_applies(uuid);
        if protected && self.spawn_protection > 0 {
            let spawn = self.world_spawn()?;
            let distance = at.0.wrapping_sub(spawn.x).wrapping_abs().max(at.2.wrapping_sub(spawn.z).wrapping_abs());
            if distance <= self.spawn_protection { return Ok(false); }
        }
        let (x, z) = (f64::from(at.0), f64::from(at.2));
        Ok(x >= border.min_x && x < border.max_x && z >= border.min_z && z < border.max_z)
    }

    /// The end of a block, fluid or random tick phase: the drops of the blocks
    /// it removed, then the callbacks of its edits.
    pub(super) fn finish_block_phase(&self, world: &mut WorldBackend, players: &mut LivePlayers, now: i64,
        border: CollisionBorder) -> Result<()> {
        let detached = std::mem::take(&mut players.fluid_drops);
        if !detached.is_empty() {
            self.spawn_detached_drops(world, players, detached)?;
        }
        self.drain_level_effects(world, players, now, border);
        Ok(())
    }

    fn spawn_detached_drops(&self, world: &WorldBackend, players: &mut LivePlayers,
        detached: Vec<main_fluid_simulation::DetachedBlock>) -> Result<()> {
        let do_tile_drops = players.world_context.rules.boolean("doTileDrops").context("doTileDrops missing")?;
        let first_id = self.entities.load(Ordering::Acquire);
        let mut staged = StagedDrops::new(players, first_id)?;
        let mut sequences = players.random_sequences.take().context("loot sequences unavailable")?;
        let rolled = detached.into_iter().map(|block| (block.at, block.drops.unwrap_or_else(|| detached_drops(
            world, block.at, block.state, do_tile_drops, &mut staged.level_random, &mut sequences)))).collect::<Vec<_>>();
        players.random_sequences = Some(sequences);
        for (at, mut drops) in rolled {
            if std::mem::take(&mut drops.experience) != 0 {
                main_world_interactions::report_once("block_drops_unavailable", "experience of a detached block");
            }
            staged.drops(players, at, drops)?;
        }
        staged.commit(self, players, first_id)
    }
    /// The game time and the current world border.
    pub(super) fn dig_context(&self) -> Result<(i64, CollisionBorder)> {
        let now = self.clock.read().map_err(|_| anyhow!("clock poisoned"))?.game_time;
        let bounds = self.border.read().map_err(|_| anyhow!("world border lock poisoned"))?
            .bounds(self.epoch.elapsed().as_millis() as i64);
        Ok((now, CollisionBorder { min_x: bounds.min_x, min_z: bounds.min_z, max_x: bounds.max_x, max_z: bounds.max_z }))
    }

    /// `handleBlockBreakAction`. Returns whether a block was broken.
    pub(super) async fn handle_block_break(&self, id: i32, at: BlockPos, action: DigAction) -> Result<bool> {
        let (now, border) = self.dig_context()?;
        let mut world = self.world.write().await;
        let mut players = self.players.write().map_err(|_| anyhow!("player registry lock poisoned"))?;
        let broken = self.dig(&mut world, &mut players, id, now, border, |session, host| session.handle(host, at, action));
        if broken { self.drain_level_effects(&mut world, &mut players, now, border); }
        Ok(broken)
    }

    /// `ServerPlayerGameMode.tick` of every digging player.
    pub(super) async fn tick_block_breaking(&self) -> Result<()> {
        if self.players.read().map_err(|_| anyhow!("player registry lock poisoned"))?.dig_sessions.is_empty() {
            return Ok(());
        }
        let (now, border) = self.dig_context()?;
        let mut world = self.world.write().await;
        let mut players = self.players.write().map_err(|_| anyhow!("player registry lock poisoned"))?;
        for id in players.dig_sessions.keys().copied().collect::<Vec<_>>() {
            if self.dig(&mut world, &mut players, id, now, border, |session, host| session.tick(host)) {
                self.drain_level_effects(&mut world, &mut players, now, border);
            }
        }
        Ok(())
    }

    /// An error forgets what the player was digging; it never ends the connection or the tick.
    fn dig(&self, world: &mut WorldBackend, players: &mut LivePlayers, id: i32, now: i64, border: CollisionBorder,
        step: impl FnOnce(&mut DigSession, &mut MainDigHost) -> Result<()>) -> bool {
        let mut session = players.dig_sessions.get(&id).copied().unwrap_or_default();
        let mut host = MainDigHost { server: self, world, players, id, now, border, broken: false };
        if let Err(error) = step(&mut session, &mut host) {
            eprintln!("{}", json!({"event":"block_dig_refused","entity_id":id,"reason":format!("{error:#}")}));
            session = DigSession::default();
        }
        let broken = host.broken;
        if players.registry.get(id).is_some() {
            players.dig_sessions.insert(id, session);
        }
        broken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::loot::enchant::{enchant, new_stack};

    fn border() -> CollisionBorder {
        CollisionBorder { min_x: -1e7, min_z: -1e7, max_x: 1e7, max_z: 1e7 }
    }
    fn named(name: &str, properties: &[(&str, &str)]) -> u32 {
        let properties = properties.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        inventory::block_state_with_properties(placement::block_named(name).unwrap(), &properties).unwrap()
    }
    fn plan(blocks: &[(BlockPos, u32)], edits: &[(BlockPos, u32, u8)]) -> (Vec<InteractionEvent>, Vec<(bool, usize)>) {
        let mut flat = world::FlatWorld::new(0, 1, 10, 9, 39);
        for &(at, state) in blocks { assert!(flat.set_block(at.0, at.1, at.2, state)); }
        let mut world = WorldBackend::Fixture(flat);
        let mut query = RuntimeInteractionWorld::new(&mut world, world::MIN_Y, world::MAX_Y + 1, border(),
            |_, _| bail!("nothing is placed")).unwrap();
        let (plan, ends) = world_interactions::plan_edits(edits, &mut query).unwrap();
        (plan.events, ends)
    }
    fn dropped(events: &[InteractionEvent]) -> Vec<BlockPos> {
        events.iter().filter_map(|event| match event {
            InteractionEvent::DropResources { position, .. } => Some(*position),
            _ => None,
        }).collect()
    }

    #[test]
    fn a_torch_on_the_broken_block_drops_within_the_same_edit() {
        let (at, up) = ((3, 80, 3), (3, 81, 3));
        let (events, ends) = plan(&[(at, 1), (up, named("minecraft:torch", &[]))], &[(at, 0, 3)]);
        assert_eq!(dropped(&events), [up]);
        assert_eq!(ends, [(true, events.len())]);
    }
    #[test]
    fn a_door_drops_from_its_lower_half_unless_that_goes_first() {
        let (low, up) = ((3, 80, 3), (3, 81, 3));
        let half = |half| named("minecraft:oak_door", &[("half", half)]);
        let blocks = [((3, 79, 3), 1), (low, half("lower")), (up, half("upper"))];
        // The lower half goes silently. Its shape update still asks the upper
        // half for drops, and the loot table has none for that half.
        let (events, ends) = plan(&blocks, &[(low, 0, 35), (up, 0, 3)]);
        assert_eq!(dropped(&events), [up]);
        assert!(ends[0].0 && !ends[1].0, "{ends:?}");
        // Without it the lower half drops once the upper one is gone.
        let (events, _) = plan(&blocks, &[(up, 0, 3)]);
        assert_eq!(dropped(&events), [low]);
        assert!(events.iter().any(|event| matches!(event,
            InteractionEvent::Write { position, state: 0, .. } if *position == low)));
    }
    #[test]
    fn carpets_and_lanterns_leave_with_their_support() {
        let (at, up) = ((3, 80, 3), (3, 81, 3));
        for (name, properties) in [("minecraft:white_carpet", &[][..]), ("minecraft:lantern", &[("hanging", "false")][..])] {
            let (events, _) = plan(&[(at, 1), (up, named(name, properties))], &[(at, 0, 3)]);
            assert_eq!(dropped(&events), [up], "{name}");
        }
        // A hanging lantern asks the block above it and not the one below.
        let hanging = named("minecraft:lantern", &[("hanging", "true")]);
        let top = (3, 82, 3);
        let blocks = [(at, 1), (up, hanging), (top, 1)];
        assert_eq!(dropped(&plan(&blocks, &[(at, 0, 3)]).0), []);
        assert_eq!(dropped(&plan(&blocks, &[(top, 0, 3)]).0), [up]);
    }
    #[test]
    fn a_chest_joins_its_neighbour_and_is_single_again_without_it() {
        let (right, left) = ((3, 80, 3), (4, 80, 3));
        let chest = |kind| named("minecraft:chest", &[("facing", "south"), ("type", kind)]);
        let last = |events: &[InteractionEvent], at| events.iter().rev().find_map(|event| match event {
            InteractionEvent::Write { position, state, .. } if *position == at => Some(*state),
            _ => None,
        });
        // The left half of a chest facing south has its partner in the west.
        let (events, _) = plan(&[(right, chest("single"))], &[(left, chest("left"), 3)]);
        assert_eq!(last(&events, right), Some(chest("right")));
        let (events, _) = plan(&[(right, chest("right")), (left, chest("left"))], &[(left, 0, 3)]);
        assert_eq!(last(&events, right), Some(chest("single")));
        assert_eq!(dropped(&events), []);
    }
    #[test]
    fn the_border_holds_its_minimum_and_not_its_maximum() {
        use placement::PlacementWorld;
        let mut world = WorldBackend::Fixture(world::FlatWorld::new(0, 1, 10, 9, 39));
        let border = CollisionBorder { min_x: -4., min_z: -4.5, max_x: 4., max_z: 4.5 };
        let mut query = RuntimeInteractionWorld::new(&mut world, world::MIN_Y, world::MAX_Y + 1, border, |_, _| Ok(true)).unwrap();
        for (x, z, inside) in [(-4, 0, true), (-5, 0, false), (3, 0, true), (4, 0, false), (0, -4, true), (0, -5, false), (0, 4, true), (0, 5, false)] {
            assert_eq!(query.inside_world_border((x, 80, z)).unwrap(), inside, "{x} {z}");
        }
    }
    #[test]
    fn mining_attributes_follow_efficiency_and_aqua_affinity() {
        let packet = |equipment: &mc121_rust::equipment::PlayerEquipment|
            mining_attributes_packet(7, mining_attributes(equipment).unwrap()).unwrap();
        let bare = packet(&Default::default());
        let mut expected = Writer::new();
        expected.varint(7).varint(2).varint(19).f64(0.).varint(0).varint(28).f64(0.2).varint(0);
        assert_eq!((bare.id, bare.payload), (0x75, expected.into_inner()));
        let mut inventory = PlayerContainer::new();
        let mut pickaxe = new_stack("minecraft:diamond_pickaxe").unwrap();
        enchant(&mut pickaxe, "minecraft:efficiency", 5).unwrap();
        inventory.set_hand_stack(0, pickaxe).unwrap();
        let equipment = mc121_rust::equipment::PlayerEquipment::from_inventory(&inventory.inventory).unwrap();
        let mut expected = Writer::new();
        expected.varint(7).varint(2).varint(19).f64(0.).varint(1)
            .string("minecraft:enchantment.efficiency/mainhand").f64(26.).varint(0)
            .varint(28).f64(0.2).varint(0);
        assert_eq!(packet(&equipment).payload, expected.into_inner());
    }
}
