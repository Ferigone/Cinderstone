//! Production composition for native scheduled fluids. Imported fluid-tick NBT,
//! block loot and custom liquid containers require their real host paths.
use super::*;
use mc121_rust::{
    chunk_lifecycle::FutureState,
    fluid_physics::FluidState,
    fluid_simulation::{
        FluidSimulation, FluidSimulationHost, FluidTickContext, FluidTickReport, FluidWorldFacts,
        ScheduledFluid,
    },
    tick::SavedTick,
    world_interactions::{self, InteractionEvent, RuntimeInteractionWorld},
};

#[derive(Default)]
pub(super) struct MainFluidRuntime {
    pub(super) simulation: FluidSimulation,
    loaded: BTreeSet<(i32, i32)>,
    saved: BTreeMap<(i32, i32), Vec<SavedTick<ScheduledFluid>>>,
    /// This is the level counter; block-tick insertion must use the same owner.
    pub sub_tick_order: i64,
    stopped: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct MainFluidCheckpoint {
    sub_tick_order: i64,
    world_random_state48: u64,
    chunks: Vec<((i32, i32), Vec<SavedTick<ScheduledFluid>>)>,
    stopped: Option<String>,
}
impl MainFluidCheckpoint {
    pub fn world_random(&self) -> Result<LegacyRandomSource> {
        ensure!(
            self.world_random_state48 < (1_u64 << 48),
            "invalid persisted fluid Level.random state"
        );
        // LegacyRandomSource::new xors its argument with the LCG multiplier.
        Ok(LegacyRandomSource::new(
            (self.world_random_state48 ^ 25_214_903_917) as i64,
        ))
    }
}
impl MainFluidRuntime {
    /// The same real change callback used by Main's Level phase, exposed over
    /// disjoint owners so a canonical falling actor can remain borrowed. This
    /// wrapper owns no replacement queue, RNG, counter or world certificate.
    pub(super) fn observe_change_with_parts(
        &mut self,
        world: &mut WorldBackend,
        random: &mut LegacyRandomSource,
        host: &mut MainFluidHost<'_>,
        facts: FluidWorldFacts,
        game_time: i64,
        position: (i32,i32,i32),
        old: u32,
        new: u32,
        flags: u8,
    ) -> Result<()> {
        self.healthy()?;
        self.sync_chunks(&host.chunks.manager,game_time)?;
        self.prepare_halo(world,host.chunks,
            (position.0.div_euclid(16),position.2.div_euclid(16)),game_time)?;
        host.gameplay.require_supported_floor()?;
        host.entity_source.as_ref().context("actual fluid callback source absent")?
            .require_owned_callback_world(world)?;
        let mut context=FluidTickContext { world,random,
            sub_tick_order:&mut self.sub_tick_order,host,facts,game_time };
        let result=self.simulation.on_block_changed_with_flags(
            &mut context,position,old,new,u32::from(flags));
        if let Err(error)=&result { self.stopped=Some(format!("{error:#}")); }
        result
    }
    pub(super) fn require_healthy(&self) -> Result<()> {
        self.healthy()
    }
    /// Capture while holding the same level lock as block/world persistence.
    /// Save delay is relative to `now`, exactly as LevelChunkTicks.save writes it.
    pub fn checkpoint(&self, now: i64, world_random_state48: u64) -> MainFluidCheckpoint {
        let mut chunks = self.saved.clone();
        for chunk in &self.loaded {
            chunks.insert(
                *chunk,
                self.simulation
                    .saved_chunk_ticks(*chunk, now)
                    .expect("loaded fluid queue exists"),
            );
        }
        MainFluidCheckpoint {
            sub_tick_order: self.sub_tick_order,
            world_random_state48,
            chunks: chunks.into_iter().collect(),
            stopped: self.stopped.clone(),
        }
    }
    /// Retain delays until the actual current FULL future loads each queue.
    pub fn from_checkpoint(saved: MainFluidCheckpoint) -> Result<Self> {
        saved.world_random()?;
        let mut result = Self {
            sub_tick_order: saved.sub_tick_order,
            stopped: saved.stopped,
            ..Self::default()
        };
        for (chunk, ticks) in saved.chunks {
            ensure!(
                ticks.iter().all(|tick| tick.pos.chunk() == chunk),
                "persisted fluid tick is outside its owning chunk"
            );
            ensure!(
                result.saved.insert(chunk, ticks).is_none(),
                "duplicate persisted fluid tick chunk"
            );
        }
        Ok(result)
    }
    pub fn pending_count(&self) -> usize {
        self.simulation.pending_count() + self.saved.values().map(Vec::len).sum::<usize>()
    }
    fn healthy(&self) -> Result<()> {
        ensure!(
            self.stopped.is_none(),
            "fluid runtime stopped: {}",
            self.stopped.as_deref().unwrap_or("")
        );
        Ok(())
    }
    pub(super) fn sync_chunks(
        &mut self,
        manager: &mc121_rust::runtime_chunk_manager::RuntimeChunkManager,
        now: i64,
    ) -> Result<()> {
        for chunk in self.loaded.iter().copied().collect::<Vec<_>>() {
            if !manager.current_full_ready(chunk) {
                let ticks = self
                    .simulation
                    .unload_chunk(chunk, now)
                    .context("fluid queue disappeared on unload")?;
                self.saved.insert(chunk, ticks);
                self.loaded.remove(&chunk);
            }
        }
        for chunk in self.saved.keys().copied().collect::<Vec<_>>() {
            if manager.current_full_ready(chunk) {
                let ticks = self.saved.remove(&chunk).unwrap();
                self.simulation.load_chunk(chunk, ticks, now)?;
                self.loaded.insert(chunk);
            }
        }
        Ok(())
    }
    /// Only native flat chunks have a known empty initial scheduled-tick list.
    /// A FULL halo is needed by wall/slope queries before any fluid mutation.
    pub(super) fn prepare_halo(
        &mut self,
        world: &WorldBackend,
        chunks: &MainChunkRuntime,
        chunk: (i32, i32),
        now: i64,
    ) -> Result<()> {
        self.healthy()?;
        ensure!(
            matches!(world, WorldBackend::Fixture(_)),
            "imported fluid-tick NBT is not connected to the native scheduler"
        );
        let min = (
            chunk.0.checked_sub(1).context("fluid halo overflow")?,
            chunk.1.checked_sub(1).context("fluid halo overflow")?,
        );
        let max = (
            chunk.0.checked_add(1).context("fluid halo overflow")?,
            chunk.1.checked_add(1).context("fluid halo overflow")?,
        );
        chunks.manager.certify_full_region(min, max)?;
        for x in min.0..=max.0 {
            for z in min.1..=max.1 {
                let at = (x, z);
                if self.loaded.contains(&at) {
                    continue;
                }
                let saved = self.saved.remove(&at).unwrap_or_default();
                self.simulation.load_chunk(at, saved, now)?;
                self.loaded.insert(at);
            }
        }
        Ok(())
    }
}

pub(super) fn current_block_ready(chunks: &MainChunkRuntime, chunk: (i32, i32)) -> Result<bool> {
    if !chunks.manager.ticking_range().in_block_ticking_range(chunk) {
        return Ok(false);
    }
    let Some(holder) = chunks.manager.holder(chunk) else {
        return Ok(false);
    };
    let snapshot = chunks
        .manager
        .holder_snapshot(holder.id)
        .context("reentrant fluid block-future query")?;
    let future = snapshot.slots[1]; // Stage::Block, never published FullStatus.
    match snapshot
        .futures
        .iter()
        .find(|(id, _)| *id == future)
        .map(|(_, state)| *state)
    {
        Some(FutureState::Success) => Ok(true),
        Some(FutureState::Exceptional | FutureState::Cancelled) => {
            bail!("current fluid BLOCK future failed at {chunk:?}")
        }
        _ => Ok(false),
    }
}

pub(super) struct MainFluidHost<'a> {
    pub(super) chunks: &'a mut MainChunkRuntime,
    pub(super) gameplay: &'a mut MainItemGameplay,
    pub(super) interactions: &'a mut main_world_interactions::WorldInteractionRuntime,
    pub(super) entity_source: &'a mut Option<NativeEntitySource>,
    pub(super) revision: &'a mut u64,
    pub(super) events: &'a broadcast::Sender<PlayerEvent>,
    pub(super) players: Vec<PlayerState>,
    pub(super) active_items: usize,
    pub(super) border: CollisionBorder,
    pub(super) random_ticks: Option<&'a mut crate::main_random_block_ticks::MainRandomBlockTicks>,
    /// Absent where no fluid spreads, so nothing can be washed away.
    /// Blocks which lost their support; `finish_block_phase` drops them.
    pub(super) detached: Option<&'a mut Vec<DetachedBlock>>,
    pub(super) loot: Option<FluidLoot<'a>>,
    /// An edit was refused because the chunks around it are not loaded.
    pub(super) deferred: bool,
}
pub(super) struct FluidLoot<'a> {
    pub(super) sequences: &'a mut Option<mc121_rust::loot::sequences::RandomSequences>,
    pub(super) do_tile_drops: bool,
    /// The sequences before the last destruction, in case its edit is refused.
    pub(super) before: Option<mc121_rust::loot::sequences::RandomSequences>,
}
/// A block that left the world during a tick phase and still owes its drops.
pub(super) struct DetachedBlock {
    pub(super) at: (i32, i32, i32),
    pub(super) state: u32,
    /// Water rolls the loot when it washes the block away. Blocks which only
    /// lost their support roll it at the end of the phase.
    pub(super) drops: Option<mc121_rust::blocks::breaking::harvest::Drops>,
}
/// Marks an error of an edit that has not changed anything yet.
#[derive(Debug)]
struct EditNotOwned;
impl std::fmt::Display for EditNotOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("block edit without an owner")
    }
}
#[derive(Clone, Copy)]
pub(super) enum PrimaryCallbacks {
    FluidCore,
    Full,
    FireCore,
}
impl MainFluidHost<'_> {
    /// `commit_block` for the level tick: an edit without an owner is reported
    /// once and leaves the block as it is.
    pub(super) fn set_block_or_skip(
        &mut self,
        world: &mut WorldBackend,
        at: (i32, i32, i32),
        state: u32,
        flags: u32,
        primary: PrimaryCallbacks,
    ) -> Result<Vec<WorldUpdate>> {
        match self.commit_block(world, at, state, flags, primary) {
            Err(error) if error.downcast_ref::<EditNotOwned>().is_some() => {
                main_world_interactions::report_once("block_edit_unavailable", &error.root_cause().to_string());
                Ok(Vec::new())
            }
            result => result,
        }
    }
    fn commit_block(
        &mut self,
        world: &mut WorldBackend,
        at: (i32, i32, i32),
        state: u32,
        flags: u32,
        primary: PrimaryCallbacks,
    ) -> Result<Vec<WorldUpdate>> {
        let mut query = RuntimeInteractionWorld::new(
            world,
            world::MIN_Y,
            world::MAX_Y + 1,
            self.border,
            |_, _| bail!("fluid state edits do not place entities"),
        )?;
        let mut plan = world_interactions::plan_edit(at, state, u8::try_from(flags)?, &mut query).context(EditNotOwned)?;
        let mut detached = Vec::new();
        plan.events.retain(|event| match event {
            InteractionEvent::DropResources { position, state } => {
                detached.push(DetachedBlock { at: *position, state: *state, drops: None });
                false
            }
            _ => true,
        });
        (|| {
            ensure!(!plan.has_required_hooks(), "tick edit reaches an unsupported block callback");
            ensure!(!plan.events.iter().any(|event| matches!(event, InteractionEvent::CreateBlockEntity(_))),
                "tick edit requires a block-entity lifecycle");
            ensure!(detached.is_empty() || self.detached.is_some(), "tick edit has no owner for block drops");
            Ok(())
        })().context(EditNotOwned)?;
        // The callbacks of every changed block run later in this tick and need
        // the chunks around it. An edit across the edge has to wait for them.
        let mut ready = BTreeSet::new();
        for event in &plan.events {
            let at = match event {
                InteractionEvent::Write { position, .. } | InteractionEvent::NeighbourNotice { position, .. } => *position,
                InteractionEvent::ScheduleBlockTick(tick) => tick.position,
                _ => continue,
            };
            let chunk = (at.0.div_euclid(16), at.2.div_euclid(16));
            if !ready.contains(&chunk) {
                if !main_block_ticks::MainBlockRuntime::halo_ready(self.chunks, chunk) {
                    self.deferred = true;
                    return Err(anyhow!("the surroundings are not loaded").context(EditNotOwned));
                }
                ready.insert(chunk);
            }
        }
        let source_edit = (|| -> Result<_> {
            self.gameplay.require_supported_floor()?;
            let WorldBackend::Fixture(flat) = &*world else {
                bail!("native fluid source requires fixture");
            };
            self.chunks.native_lighting_mut()?.require_current(flat)?;
            self.entity_source
                .as_ref()
                .context("native fluid entity source unavailable")?
                .require_fluid_history(world, &self.interactions.fluid_shapes)?;
            crate::main_native_source::callbacks_can_complete(world, &plan)?;
            let source = self.entity_source.as_ref().context("native fluid entity source unavailable")?;
            // Gravel above dying grass starts to fall, for example.
            let token = match &self.interactions.block_ticks {
                Some(owner) if self.detached.is_some() => source.prepare_owned_edit_with_block_ticks(world, &plan, owner)?,
                _ => source.prepare_owned_edit(world, &plan)?,
            };
            token.require_fluid_history(&self.interactions.fluid_shapes)?;
            Ok(token)
        })();
        let source_edit = match source_edit {
            Ok(token) => Some(token),
            // An edit outside the observed history would end building for good,
            // so it is skipped as long as that history is intact.
            Err(error) if self.active_items != 0
                || self.entity_source.as_ref().is_some_and(|source| source.require_owned_callback_world(world).is_ok()) =>
            {
                return Err(error.context(EditNotOwned));
            }
            Err(_) => None,
        };
        self.interactions.can_append(plan.events.len())?;
        if let Some(ticks) = &mut self.random_ticks {
            ticks.prepare_plan(world, &plan)?;
        }
        let mut changes = main_world_interactions::commit_fixture_plan(world, &plan)?
            .context("native fluid atomic mutation requires the fixture backend")?;
        if let Some(owner) = &mut self.detached {
            owner.append(&mut detached);
        }
        if let Some(ticks) = &mut self.random_ticks {
            ticks.observe_plan(&plan)?;
        }
        if !changes.is_empty() {
            if let Some(source) = self.entity_source {
                if let Some(token) = source_edit {
                    source.observe_owned_commit(token, world)?;
                } else {
                    source.invalidate("scheduled fluid mutation has no complete native callback/cache transaction");
                }
            }
            for change in &changes {
                if let WorldUpdate::Block(b) = change {
                    self.gameplay
                        .observe_block_change((b.x, b.y, b.z), b.state)?;
                    self.chunks.invalidate_block_lighting((b.x, b.y, b.z))?;
                }
            }
        }
        changes.extend(self.chunks.settle_lighting(world)?);
        let mut primary_seen = false;
        // The fluid core has no part in what a washed away lever, button, plate
        // or repeater still tells its neighbours.
        let removed = plan.events.iter().find_map(|event| match event {
            InteractionEvent::Write { position, old_state, .. } if *position == at => Some(*old_state),
            _ => None,
        });
        let signals = match removed {
            Some(old) if matches!(primary, PrimaryCallbacks::FluidCore) => {
                let block = mc121_rust::redstone::block(old)?;
                block.min != mc121_rust::redstone::block(state)?.min && !matches!(block.on_remove.as_str(), "dtb" | "dfy")
            }
            _ => false,
        };
        self.interactions.append(
            -1,
            plan.events.into_iter().filter_map(|event| match event {
                InteractionEvent::Write {
                    position,
                    old_state,
                    state,
                    flags,
                } if position == at && !primary_seen => {
                    primary_seen = true;
                    match primary {
                        PrimaryCallbacks::FluidCore if !signals => None,
                        PrimaryCallbacks::FluidCore | PrimaryCallbacks::Full => Some(InteractionEvent::Write {
                            position,
                            old_state,
                            state,
                            flags,
                        }),
                        PrimaryCallbacks::FireCore => {
                            Some(InteractionEvent::FluidOnlyBlockChanged {
                                position,
                                old_state,
                                state,
                                flags,
                            })
                        }
                    }
                }
                event => Some(event),
            }),
        );
        if let (true, Some(old)) = (signals, removed) {
            self.interactions.mark_fluid_primary(at, old, state);
        }
        Ok(changes)
    }
}
impl FluidSimulationHost for MainFluidHost<'_> {
    fn set_block(
        &mut self,
        world: &mut WorldBackend,
        at: (i32, i32, i32),
        state: u32,
        flags: u32,
    ) -> Result<Vec<WorldUpdate>> {
        self.set_block_or_skip(world, at, state, flags, PrimaryCallbacks::FluidCore)
    }
    fn destruction_refused(&mut self, at: (i32, i32, i32)) {
        if let Some(detached) = &mut self.detached {
            detached.pop_if(|block| block.at == at && block.drops.is_some());
        }
        if let Some(loot) = &mut self.loot {
            if let Some(before) = loot.before.take() {
                *loot.sequences = Some(before);
            }
        }
    }
    fn before_destroying_block(
        &mut self,
        world: &mut WorldBackend,
        at: (i32, i32, i32),
        old: u32,
        random: &mut LegacyRandomSource,
    ) -> Result<()> {
        let loot = self.loot.as_mut().with_context(|| format!("water destruction at {at:?} has no loot owner"))?;
        let sequences = loot.sequences.as_mut().context("loot sequences unavailable")?;
        loot.before = Some(sequences.clone());
        let drops = main_block_break::detached_drops(world, at, old, loot.do_tile_drops, random, sequences);
        self.detached.as_mut().context("washed away blocks have no owner")?
            .push(DetachedBlock { at, state: old, drops: Some(drops) });
        Ok(())
    }
    fn level_event(&mut self, event: i32, at: (i32, i32, i32), data: i32) -> Result<()> {
        let recipients = self
            .players
            .iter()
            .filter(|p| {
                let dx = p.position.x - f64::from(at.0);
                let dy = p.position.y - f64::from(at.1);
                let dz = p.position.z - f64::from(at.2);
                dx * dx + dy * dy + dz * dz < 64. * 64.
            })
            .map(|p| p.entity_id)
            .collect::<Vec<_>>();
        if !recipients.is_empty() {
            let _ = self.events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(recipients),
                packets: Arc::new(vec![mc121_rust::item_effects::level_event_packet(
                    event, at, data, false,
                )]),
            });
        }
        Ok(())
    }
    fn place_custom_liquid(
        &mut self,
        world: &mut WorldBackend,
        at: (i32, i32, i32),
        state: u32,
        fluid: FluidState,
    ) -> Result<Vec<WorldUpdate>> {
        // CandleBlock.placeLiquid. Nothing here can light a candle yet, so the
        // sound of putting one out is not needed.
        let property = |name: &str| mc121_rust::inventory::block_state_property(state, name);
        if property("waterlogged").as_deref() != Some("false")
            || fluid.kind != mc121_rust::fluid_physics::FluidKind::Water || !fluid.source
        {
            return Ok(Vec::new());
        }
        let mut wet = BTreeMap::from([("waterlogged".to_owned(), "true".to_owned())]);
        if property("lit").is_some() {
            wet.insert("lit".into(), "false".into());
        }
        let state = mc121_rust::inventory::block_state_with_properties(state, &wet)?;
        self.set_block_or_skip(world, at, state, 3, PrimaryCallbacks::FluidCore)
    }
    fn take_deferred(&mut self) -> bool {
        std::mem::take(&mut self.deferred)
    }
    fn block_changes(&mut self, changes: &[WorldUpdate]) -> Result<()> {
        let mut packets = Vec::with_capacity(changes.len());
        for change in changes {
            match change {
                WorldUpdate::Block(b) => packets.push(Packet {
                    id: 0x09,
                    payload: encoded(|w| {
                        w.i64(pack_position(b.x, b.y, b.z)).varint(b.state as i32);
                    }),
                }),
                WorldUpdate::Light { payload, .. } => packets.push(Packet {
                    id: 0x2a,
                    payload: payload.to_vec(),
                }),
                WorldUpdate::Acknowledge { .. } | WorldUpdate::BlockResync { .. } => {
                    bail!("fluid mutation unexpectedly returned a player protocol event")
                }
            }
        }
        if !packets.is_empty() {
            *self.revision = self
                .revision
                .checked_add(1)
                .context("world revision exhausted")?;
            let _ = self.events.send(PlayerEvent::World {
                revision: *self.revision,
                packets: Arc::new(packets),
            });
        }
        Ok(())
    }
}

pub(super) fn facts(context: &WorldContext) -> Result<FluidWorldFacts> {
    Ok(FluidWorldFacts {
        ultrawarm: context.dimension.ultrawarm,
        water_source_conversion: context
            .rules
            .boolean("waterSourceConversion")
            .context("water source rule missing")?,
        lava_source_conversion: context
            .rules
            .boolean("lavaSourceConversion")
            .context("lava source rule missing")?,
    })
}

impl LivePlayers {
    fn fluid_frame(
        &mut self,
        world: &mut WorldBackend,
        game_time: i64,
        border: CollisionBorder,
        events: &broadcast::Sender<PlayerEvent>,
        change: Option<((i32, i32, i32), u32, u32, u8)>,
    ) -> Result<FluidTickReport> {
        let world_facts = facts(&self.world_context)?;
        let do_tile_drops = self.world_context.rules.boolean("doTileDrops").context("doTileDrops missing")?;
        let players = self.registry.snapshot();
        let active_items = self.item_runtime.item_count();
        let Self {
            fluid_runtime: runtime,
            chunk_runtime,
            item_runtime,
            gameplay,
            world_interactions,
            entity_source,
            world_revision,
            random_block_ticks,
            random_sequences,
            fluid_drops,
            ..
        } = self;
        runtime.healthy()?;
        runtime.sync_chunks(&chunk_runtime.manager, game_time)?;
        if let Some((p, _, _, _)) = change {
            runtime.prepare_halo(
                world,
                chunk_runtime,
                (p.0.div_euclid(16), p.2.div_euclid(16)),
                game_time,
            )?;
        }
        let mut tickable = BTreeSet::new();
        if change.is_none() {
            for chunk in runtime.loaded.iter().copied().collect::<Vec<_>>() {
                if runtime.simulation.chunk_has_ticks(chunk)
                    && current_block_ready(chunk_runtime, chunk)?
                {
                    runtime.prepare_halo(world, chunk_runtime, chunk, game_time)?;
                    tickable.insert(chunk);
                }
            }
        }
        let mut host = MainFluidHost {
            chunks: chunk_runtime,
            gameplay,
            interactions: world_interactions,
            entity_source,
            revision: world_revision,
            events,
            players,
            active_items,
            border,
            random_ticks: Some(random_block_ticks),
            detached: Some(fluid_drops),
            loot: Some(FluidLoot { sequences: random_sequences, do_tile_drops, before: None }),
            deferred: false,
        };
        let mut context = FluidTickContext {
            world,
            random: item_runtime.world_random_mut(),
            sub_tick_order: &mut runtime.sub_tick_order,
            host: &mut host,
            facts: world_facts,
            game_time,
        };
        let result = if let Some((p, old, new, flags)) = change {
            runtime
                .simulation
                .on_block_changed_with_flags(&mut context, p, old, new, u32::from(flags))
                .map(|()| FluidTickReport::default())
        } else {
            runtime
                .simulation
                .tick_due(&mut context, 65_536, |chunk| tickable.contains(&chunk))
        };
        if let Err(error) = &result {
            runtime.stopped = Some(format!("{error:#}"));
        }
        result
    }
    pub(super) fn observe_fluid_change(
        &mut self,
        world: &mut WorldBackend,
        position: (i32, i32, i32),
        old: u32,
        new: u32,
        flags: u8,
        now: i64,
        border: CollisionBorder,
        events: &broadcast::Sender<PlayerEvent>,
    ) -> Result<()> {
        self.fluid_frame(
            world,
            now,
            border,
            events,
            Some((position, old, new, flags)),
        )
        .map(|_| ())
    }
    pub(super) fn schedule_water_tick(
        &mut self,
        world: &mut WorldBackend,
        position: (i32, i32, i32),
        now: i64,
    ) -> Result<()> {
        let facts = facts(&self.world_context)?;
        self.fluid_runtime.prepare_halo(
            world,
            &self.chunk_runtime,
            (position.0.div_euclid(16), position.2.div_euclid(16)),
            now,
        )?;
        self.fluid_runtime.simulation.schedule(
            ScheduledFluid::Water,
            position,
            now,
            facts.delay(ScheduledFluid::Water),
            &mut self.fluid_runtime.sub_tick_order,
        )?;
        Ok(())
    }
}
impl Server {
    pub(super) async fn tick_fluid_world(&self) -> Result<FluidTickReport> {
        let game_time = self
            .clock
            .read()
            .map_err(|_| anyhow!("world clock lock poisoned"))?
            .game_time;
        let bounds = self
            .border
            .read()
            .map_err(|_| anyhow!("world border lock poisoned"))?
            .bounds(self.epoch.elapsed().as_millis() as i64);
        let border = CollisionBorder {
            min_x: bounds.min_x,
            min_z: bounds.min_z,
            max_x: bounds.max_x,
            max_z: bounds.max_z,
        };
        let mut world = self.world.write().await;
        let mut players = self
            .players
            .write()
            .map_err(|_| anyhow!("player registry lock poisoned"))?;
        let report = players.fluid_frame(&mut world, game_time, border, &self.entity_events, None)?;
        self.finish_block_phase(&mut world, &mut players, game_time, border)?;
        Ok(report)
    }
}
