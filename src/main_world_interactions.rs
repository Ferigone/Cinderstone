//! Packet-facing staged building operations. Main owns registration and effect
//! dispatch; pending work is retained explicitly instead of being discarded.
use super::*;
use mc121_rust::components::text::Component;
use mc121_rust::placement::PlacementWorld;
use mc121_rust::world_interactions::{
    self, InteractionEvent, InteractionPlan, InteractionResult, RuntimeInteractionWorld,
};
use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub(super) struct PendingInteractionEffect {
    pub actor: i32,
    pub actor_position: Option<Position>,
    pub fluid_callback_done: bool,
    pub redstone_callback_done: bool,
    pub fire_callback_done: bool,
    pub event: InteractionEvent,
}
pub(super) struct WorldInteractionRuntime {
    pending: VecDeque<PendingInteractionEffect>,
    pub(super) fluid_shapes: mc121_rust::fluid_physics::FluidShapeCache,
    pub(super) block_ticks: Option<main_block_ticks::EditBlockTicks>,
}
impl Default for WorldInteractionRuntime {
    fn default() -> Self {
        Self::new(false)
    }
}
impl WorldInteractionRuntime {
    pub(super) fn new(fresh_native: bool) -> Self {
        use mc121_rust::fluid_physics::{FluidShapeCache, FluidShapeOwner};
        Self {
            pending: VecDeque::new(),
            block_ticks: None,
            fluid_shapes: if fresh_native {
                FluidShapeCache::from_observed_empty_owners(FluidShapeOwner::ALL)
            } else {
                FluidShapeCache::unknown()
            },
        }
    }
    pub(super) fn mark_redstone_primary(&mut self,p:(i32,i32,i32),old:u32,new:u32){for effect in self.pending.iter_mut().rev(){if matches!(effect.event,InteractionEvent::FluidBlockChanged{position,old_state,state,..}|InteractionEvent::FluidOnlyBlockChanged{position,old_state,state,..} if position==p&&old_state==old&&state==new){effect.redstone_callback_done=true;break;}}}
    /// The fluid and fire callbacks of this write need no further run.
    pub(super) fn mark_fluid_primary(&mut self, at: (i32, i32, i32), old: u32, new: u32) {
        if let Some(effect) = self.pending.iter_mut().rev().find(|effect| matches!(effect.event,
            InteractionEvent::FluidBlockChanged { position, old_state, state, .. }
                if position == at && old_state == old && state == new))
        {
            effect.fluid_callback_done = true;
            effect.fire_callback_done = true;
        }
    }
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
    pub fn pop_front(&mut self) -> Option<PendingInteractionEffect> {
        self.pending.pop_front()
    }
    pub fn push_front(&mut self, effect: PendingInteractionEffect) {
        self.pending.push_front(effect);
    }
    pub(super) fn can_append(&self, count: usize) -> Result<()> {
        ensure!(
            self.pending
                .len()
                .checked_add(count)
                .is_some_and(|n| n <= 65_536),
            "pending interaction work limit reached"
        );
        Ok(())
    }
    pub(super) fn append(
        &mut self,
        actor: i32,
        events: impl IntoIterator<Item = InteractionEvent>,
    ) {
        self.pending.extend(
            events
                .into_iter()
                .map(|event| match event {
                    InteractionEvent::Write {
                        position,
                        old_state,
                        state,
                        flags,
                    } => InteractionEvent::FluidBlockChanged {
                        position,
                        old_state,
                        state,
                        flags,
                    },
                    event => event,
                })
                .map(|event| PendingInteractionEffect {
                    actor,
                    actor_position: None,
                    fluid_callback_done: false,
                    redstone_callback_done: false,
                    fire_callback_done: false,
                    event,
                }),
        );
    }
    pub(super) fn append_from_player(
        &mut self,
        actor: i32,
        actor_position: Position,
        events: impl IntoIterator<Item = InteractionEvent>,
    ) {
        let start = self.pending.len();
        self.append(actor, events);
        for pending in self.pending.iter_mut().skip(start) {
            pending.actor_position = Some(actor_position);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MainInteractionResult {
    Applied,
    Rejected,
    Pass,
    Unsupported,
}

#[derive(Debug, Default)]
pub(super) struct InteractionDrain {
    pub processed: usize,
    pub pending: usize,
    pub blocked: Option<String>,
}

fn publish_audience(
    registry: &EntityRegistry,
    events: &broadcast::Sender<PlayerEvent>,
    origin: Vec3,
    radius: f64,
    excluded: Option<i32>,
    packet: Packet,
) {
    let recipients = registry
        .snapshot()
        .into_iter()
        .filter(|player| {
            let d =
                Vec3::new(player.position.x, player.position.y, player.position.z).subtract(origin);
            Some(player.entity_id) != excluded
                && (d.x * d.x + d.y * d.y) + d.z * d.z < radius * radius
        })
        .map(|player| player.entity_id)
        .collect::<Vec<_>>();
    if !recipients.is_empty() {
        let _ = events.send(PlayerEvent::WorldAudience {
            recipients: Arc::new(recipients),
            packets: Arc::new(vec![packet]),
        });
    }
}

fn block_sound_packet(
    sound_id: i32,
    category: i32,
    origin: Vec3,
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Packet {
    let mut out = Writer::new();
    out.varint(sound_id + 1)
        .varint(category)
        .i32((origin.x * 8.) as i32)
        .i32((origin.y * 8.) as i32)
        .i32((origin.z * 8.) as i32)
        .f32(volume)
        .f32(pitch)
        .i64(seed);
    Packet {
        id: 0x68,
        payload: out.into_inner(),
    }
}

impl LivePlayers {
    /// Consume the shared FIFO under the level and player locks. Unsupported
    /// work remains at its original position, together with its stated reason.
    pub(super) fn drain_world_interactions(
        &mut self,
        world: &mut WorldBackend,
        now: i64,
        border: CollisionBorder,
        in_overworld: bool,
        events: &broadcast::Sender<PlayerEvent>,
        limit: usize,
    ) -> InteractionDrain {
        let mut report = InteractionDrain::default();
        for _ in 0..limit {
            let Some(mut effect) = self.world_interactions.pop_front() else {
                break;
            };
            let result = (|| -> Result<()> {
                match &effect.event {
                    InteractionEvent::FluidBlockChanged { position, old_state, state, flags } => {
                        if !effect.fluid_callback_done {
                            self.observe_fluid_change(world, *position, *old_state, *state, *flags, now, border, events)?;
                            effect.fluid_callback_done = true;
                        }
                        if !effect.fire_callback_done {self.observe_fire_change(world,*position,*old_state,*state,now,border,events)?;effect.fire_callback_done=true;}
                        if !effect.redstone_callback_done {
                            // The ordered plan already carries Anvil.onPlace's
                            // one schedule attempt immediately after this write.
                            // Its old callback is proved inherited/unchanged;
                            // executing the redstone dispatcher would duplicate
                            // the schedule or reject the real FallingBlock class.
                            if !main_falling_block_spawn::represented_anvil_change(*old_state,*state)? {
                                self.observe_redstone_change(world,*position,*old_state,*state,now,border,events)?;
                            }
                            effect.redstone_callback_done=true;
                        }
                    },
                    InteractionEvent::FluidOnlyBlockChanged { position, old_state, state, flags } => {
                        if !effect.fluid_callback_done{self.observe_fluid_change(world,*position,*old_state,*state,*flags,now,border,events)?;effect.fluid_callback_done=true;}
                        if !effect.redstone_callback_done{self.observe_redstone_change(world,*position,*old_state,*state,now,border,events)?;effect.redstone_callback_done=true;}
                    },
                    InteractionEvent::ScheduleWaterTick { position } => self.schedule_water_tick(world, *position, now)?,
                    InteractionEvent::NeighbourNotice { position, source_state } => {
                        self.observe_redstone_neighbors(world,*position,*source_state,now,border,events)?;
                    },
                    InteractionEvent::LevelEvent { position, event, data } => {
                        let origin = Vec3::new(f64::from(position.0), f64::from(position.1), f64::from(position.2));
                        publish_audience(&self.registry, events, origin, 64., None,
                            mc121_rust::item_effects::level_event_packet(*event, *position, *data, false));
                    },
                    InteractionEvent::PlaceSound { position, sound_id, volume, pitch, exclude_actor } => {
                        let seed = self.item_runtime.next_sound_seed()?;
                        let origin = Vec3::new(f64::from(position.0) + 0.5, f64::from(position.1) + 0.5, f64::from(position.2) + 0.5);
                        publish_audience(&self.registry, events, origin, f64::from(if *volume > 1. { 16. * *volume } else { 16. }),
                            exclude_actor.then_some(effect.actor), block_sound_packet(*sound_id, 4, origin, *volume, *pitch, seed));
                    },
                    InteractionEvent::ToggleSound { position, sound_id, volume, pitch_scale, pitch_offset, exclude_actor } => {
                        self.item_runtime.sound_random_state48().context("actual level sound RNG owner unavailable")?;
                        let pitch = self.item_runtime.world_random_mut().next_f32() * *pitch_scale + *pitch_offset;
                        let seed = self.item_runtime.next_sound_seed()?;
                        let origin = Vec3::new(f64::from(position.0) + 0.5, f64::from(position.1) + 0.5, f64::from(position.2) + 0.5);
                        publish_audience(&self.registry, events, origin, f64::from(if *volume > 1. { 16. * *volume } else { 16. }),
                            exclude_actor.then_some(effect.actor), block_sound_packet(*sound_id, 4, origin, *volume, pitch, seed));
                    },
                    InteractionEvent::PlayerSound { sound_id, volume, pitch } => {
                        let position = effect.actor_position.context("bucket sound has no retained original actor position")?;
                        let origin = Vec3::new(position.x, position.y, position.z);
                        let seed = self.item_runtime.next_sound_seed()?;
                        publish_audience(&self.registry, events, origin, f64::from(if *volume > 1. { 16. * *volume } else { 16. }),
                            Some(effect.actor), block_sound_packet(*sound_id, 7, origin, *volume, *pitch, seed));
                    },
                    InteractionEvent::GameEvent { position, name } => {
                        let radius = world_interactions::game_event_radius(name)?;
                        let min = ((position.0 - radius).div_euclid(16), (position.2 - radius).div_euclid(16));
                        let max = ((position.0 + radius).div_euclid(16), (position.2 + radius).div_euclid(16));
                        let region = self.chunk_runtime.certify_current_query_region(world, &mut self.chunk_transports, events, now, min, max)?;
                        let mut frame = self.gameplay.frame_current(&self.registry, &self.chunk_runtime.manager, in_overworld, region);
                        mc121_rust::game_event_context::post_to_empty_registries(&mut frame,
                            mc121_rust::game_event_context::GameEventPost {
                                position: Vec3::new(f64::from(position.0) + 0.5, f64::from(position.1) + 0.5, f64::from(position.2) + 0.5),
                                notification_radius: radius,
                            })?;
                    },
                    InteractionEvent::ScheduleBlockTick(tick) => self.schedule_native_block_tick(world,tick,now)?,
                    InteractionEvent::DropResources { position, state } => bail!("actual loot context required for state {state} at {position:?}"),
                    InteractionEvent::CreateBlockEntity(entity) => {
                        let WorldBackend::Fixture(flat)=world else{bail!("imported BE lifecycle unavailable")};
                        let expected_name = if let Some(kind) = mc121_rust::native_block_entities::furnace_kind(entity.state) {
                            flat.native_block_entities().furnace_validate_at(entity.position,entity.state)?;
                            mc121_rust::native_block_entities::furnace_name(kind)
                        } else {
                            flat.native_block_entities().validate_at(entity.position,entity.state)?;
                            mc121_rust::native_block_entities::container_kind(entity.state).context("unsupported BE owner")?.name()
                        };
                        ensure!(entity.type_name == expected_name, "BE type differs from real owner");
                    },
                    InteractionEvent::RequiredHook{position,state,hook,declaring_class} if *hook=="setPlacedBy"&&declaring_class=="dia"&&mc121_rust::redstone::owns_placed_by(*state)?=>self.redstone_set_placed_by(world,*position,*state,now,border,events)?,
                    InteractionEvent::RequiredHook { hook, declaring_class, .. } => bail!("{declaring_class}.{hook} executor required"),
                    InteractionEvent::BucketEvaporation { .. } => bail!("ultrawarm bucket evaporation requires the original Math.random particle owner"),
                    InteractionEvent::Write { .. } => bail!("uncommitted write reached the effect queue"),
                }
                Ok(())
            })();
            if let Err(error) = result {
                self.world_interactions.push_front(effect);
                report.blocked = Some(format!("{error:#}"));
                break;
            }
            report.processed += 1;
        }
        report.pending = self.world_interactions.pending_count();
        if report.pending == 0
            && self
                .entity_source
                .as_ref()
                .is_some_and(|source| source.has_pending_edits())
        {
            if let Err(error) = self.complete_native_source_edits(world) {
                report.blocked = Some(format!("native source completion: {error:#}"));
            }
        }
        report
    }
}

/// BlockItem uses CollisionGetter.isUnobstructed(state,pos,EMPTY), whose
/// EntityGetter source argument is genuinely null. There is no source actor
/// to exclude and no same-vehicle comparison to fabricate for this call.
/// Evidence: pinned direct javap of CollisionGetter (dcg), mapped31–32, and
/// EntityGetter (dcn), mapped37–48; the same source-lock applies to this stage.
pub(super) fn unobstructed_by_native_entities(
    players: &mut LivePlayers,
    state: u32,
    at: (i32, i32, i32),
) -> Result<bool> {
    use mc121_rust::runtime_entity_index::EntityKind;
    let boxes = geometry::static_block_collision_boxes(state)
        .context("dynamic placement collision required")?;
    let offset = Vec3::new(f64::from(at.0), f64::from(at.1), f64::from(at.2));
    let mut query_bounds: Option<Aabb> = None;
    for raw in boxes {
        let bounds = Aabb::new(raw[0], raw[1], raw[2], raw[3], raw[4], raw[5]).moved(offset);
        if geometry::VoxelShape::from_aabb(bounds).is_empty() { continue; }
        query_bounds = Some(match query_bounds {
            None => bounds,
            Some(previous) => Aabb::new(
                previous.min_x.min(bounds.min_x), previous.min_y.min(bounds.min_y),
                previous.min_z.min(bounds.min_z), previous.max_x.max(bounds.max_x),
                previous.max_y.max(bounds.max_y), previous.max_z.max(bounds.max_z),
            ),
        });
    }
    // The original returns before getEntities when the actual shape is empty.
    let Some(query_bounds) = query_bounds else { return Ok(true); };
    let LivePlayers { item_runtime, registry, player_motion_runtime, falling_blocks, .. } = players;
    let actual_bounds = |handle: mc121_rust::runtime_entity_index::EntityHandle,
                         kind: EntityKind| -> Result<Option<Aabb>> {
        match kind {
            EntityKind::Player => {
                let player = registry.get(handle.id).context("indexed placement player is absent")?;
                // EntityGetter.getEntities uses NO_SPECTATORS before the
                // later isRemoved/blocksBuilding/shape tests.
                if player.gamemode == 3 { return Ok(None); }
                let body = player_motion_runtime.physical(handle.id)
                    .context("placement requires the actual current player body")?;
                ensure!(body.entity_id == handle.id && body.uuid == player.profile.uuid,
                    "placement player/body identity changed");
                // LivingEntity's real constructor sets blocksBuilding=true;
                // Player does not replace that inherited field.
                Ok((!body.removed).then_some(body.bounds))
            }
            EntityKind::FallingBlock => {
                let actor = falling_blocks.get(handle)
                    .context("indexed placement falling actor is absent")?;
                ensure!(actor.state.entity_id == handle.id, "placement falling actor identity changed");
                Ok((!actor.state.removed && actor.state.blocks_building).then_some(actor.state.bounds))
            }
            // These genuine nonliving classes retain Entity's false JVM
            // blocksBuilding default. No fake Item/XP bounds or body is used.
            EntityKind::Item | EntityKind::ExperienceOrb => Ok(None),
        }
    };
    // Native IDs are positive. -1 represents the actual null exclusion in
    // this existing shared-query API; it is not a substitute source entity.
    let blockers = item_runtime.query_native_entities(query_bounds, -1,
        |handle, kind| actual_bounds(handle, kind))?;
    for handle in blockers {
        let kind = item_runtime.entity_kind(handle).context("placement entity generation changed")?;
        let Some(bounds) = actual_bounds(handle, kind)? else { continue; };
        if static_block_intersects(state, at, bounds)
            .context("dynamic placement collision required")?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// CropBlock and CaveVinesBlock survival which fails without the light and
/// growing-plant owners: ordinary eating while looking at the ground.
fn cannot_grow_at(item: i32, at: (i32, i32, i32), world: &mut impl PlacementWorld) -> Result<bool> {
    Ok(match inventory::item_name(item) {
        Some("carrot" | "potato") => placement::placement_block_name(
            world.block((at.0, at.1.wrapping_sub(1), at.2))?)? != "minecraft:farmland",
        Some("glow_berries") => world.block((at.0, at.1.wrapping_add(1), at.2))? == 0,
        _ => false,
    })
}

/// This transaction has an actual rollback image for the native backend.
/// Imported Anvil multi-file commit is not silently emulated by repeated edits.
pub(super) fn commit_fixture_plan(
    world: &mut WorldBackend,
    plan: &InteractionPlan,
) -> Result<Option<Vec<WorldUpdate>>> {
    let WorldBackend::Fixture(current) = world else {
        return Ok(None);
    };
    for (at, expected) in &plan.read_set {
        ensure!(
            current.block(at.0, at.1, at.2) == *expected,
            "world changed during placement planning"
        );
    }
    let mut staged = current.clone();
    let mut changes = Vec::new();
    for event in &plan.events {
        if let InteractionEvent::Write {
            position,
            old_state,
            state,
            ..
        } = event
        {
            ensure!(
                staged.block(position.0, position.1, position.2) == *old_state,
                "staged placement state changed"
            );
            placement::placement_block_name(*state)?;
            if staged.set_block(position.0, position.1, position.2, *state) {
                changes.push(WorldUpdate::Block(BlockChange {
                    x: position.0,
                    y: position.1,
                    z: position.2,
                    state: *state,
                }));
            }
        }
    }
    *current = staged;
    Ok(Some(changes))
}

/// The BlockItem stack an accepted placement uses up, validated before commit.
pub(super) struct PlacementUse {
    container: SharedContainer,
    uuid: [u8; 16],
    hand: i32,
    stack: ItemStack,
    infinite_materials: bool,
    used: mc121_rust::player_stats::StatKey,
}
impl PlacementUse {
    fn new(container: &SharedContainer, player: &PlayerState, hand: i32, stack: &ItemStack) -> Result<Self> {
        let name = inventory::item_name(stack.item_id).context("placed item name missing")?;
        Ok(Self {
            container: container.clone(), uuid: player.profile.uuid, hand, stack: stack.clone(),
            infinite_materials: player.gamemode == 1,
            used: mc121_rust::player_stats::stat_key("minecraft:used", &format!("minecraft:{name}"))
                .context("placed item statistic missing")?,
        })
    }
}

/// Write the block and shrink the used hand in one menu transaction. None
/// leaves the world and the stack as they were; the ordinary menu tick sends
/// the shrunk slot, exactly like AbstractContainerMenu.broadcastChanges.
fn commit_placement(
    world: &mut WorldBackend, plan: &InteractionPlan, used: Option<&PlacementUse>,
) -> Result<Option<Vec<WorldUpdate>>> {
    let Some(used) = used else { return commit_fixture_plan(world, plan) };
    used.container.transact(|menu| {
        if menu.inventory.selected_stack(used.hand)? != &used.stack { return Ok((None, vec![])); }
        if !used.infinite_materials {
            menu.use_up_hand_item(used.hand, 1, ItemStack::empty())?;
        }
        let changes = commit_fixture_plan(world, plan)?;
        if changes.is_none() { menu.set_hand_stack(used.hand, used.stack.clone())?; }
        Ok((changes, vec![]))
    })
}

/// BlockItem.place copies the block_state component to the block and every
/// other patched component to a block entity. PlacedComponents owns the second
/// step for containers and furnaces; without an owner the data would be lost.
fn placement_keeps_components(stack: &ItemStack, plan: &InteractionPlan) -> Result<bool> {
    let mut patch = stack.clone();
    patch.normalize_patch();
    if patch.components.is_empty() && patch.removed_components.is_empty() { return Ok(true); }
    let block_state = patch.component_value(53)?
        .is_some_and(|value| value["properties"].as_array().is_some_and(|v| !v.is_empty()));
    use mc121_rust::native_block_entities::{container_kind, furnace_kind};
    Ok(!block_state && !plan.events.iter().any(|event| matches!(event, InteractionEvent::CreateBlockEntity(entity)
        if container_kind(entity.state).is_none() && furnace_kind(entity.state).is_none())))
}

/// The item of `wasBlockPlacementAttempt`: a BlockItem, or a bucket other than milk.
/// None of them has a cooldown.
fn places_blocks(stack: &ItemStack) -> bool {
    !stack.is_empty() && (placement::item_placing_state(stack.item_id).is_some()
        || inventory::item_name(stack.item_id).is_some_and(|name| name.ends_with("bucket") && name != "milk_bucket"))
}

const VOID_AIR: u32 = 12_958;

/// Name a missing effect in the log the first time it is skipped. Skipping one
/// effect must not end the level tick, and repeating the line would flood the log.
pub(super) fn report_once(event: &'static str, name: &str) {
    static REPORTED: std::sync::Mutex<BTreeSet<(&'static str, String)>> = std::sync::Mutex::new(BTreeSet::new());
    if REPORTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert((event, name.to_owned())) {
        eprintln!("{}", json!({"event":event,"name":name}));
    }
}

/// Progress of one use-item-on request, for its refusal handling.
#[derive(Default)]
struct UseOnAttempt {
    /// Owners may already have changed, so an error cannot become a refusal.
    mutating: bool,
    /// The BlockItem stack whose placement was tried.
    placing: Option<ItemStack>,
}

impl Server {
    /// ServerGamePacketListenerImpl.handleUseItemOn sends clicked, then adjacent
    /// authoritative states even when useItemOn rejects placement. Queue on the
    /// block stream (not direct socket output). Successful use queues these
    /// before its ordinary block publication, as Java's chunk tick does. Do not broadcast these
    /// corrections to observers or filter them by the client's loaded chunks.
    pub(super) async fn finish_use_item_on(
        &self, id: i32, target: (i32,i32,i32), direction: geometry::Direction, sequence: i32,
    ) -> Result<()> {
        let mut world = self.world.write().await;
        self.publish_use_item_on_resync(&mut world,id,target,direction)?;
        self.acknowledge_block_changes_up_to(id,sequence)
    }

    fn publish_use_item_on_resync(
        &self, world: &mut WorldBackend, id: i32, target: (i32,i32,i32), direction: geometry::Direction,
    ) -> Result<()> {
        let delta = direction.step();
        let adjacent = (target.0.wrapping_add(delta.0), target.1.wrapping_add(delta.1), target.2.wrapping_add(delta.2));
        let block = |world: &mut WorldBackend, at: (i32,i32,i32)| -> Result<BlockChange> {
            // Level.getBlockState outside the build height.
            let state = if (world::MIN_Y..=world::MAX_Y).contains(&at.1) { world.block(at.0,at.1,at.2)? } else { VOID_AIR };
            Ok(BlockChange { x: at.0, y: at.1, z: at.2, state })
        };
        let blocks = [block(world,target)?, block(world,adjacent)?];
        let _ = self.changes.send(WorldUpdate::BlockResync { player: id, blocks });
        Ok(())
    }

    /// Replace the old single-state use-item-on branch with this call. Empty
    /// hands can open doors; secondary use skips that block interaction.
    /// Every refusal also corrects the used slot, whose shrink the client of a
    /// player without infinite materials predicted.
    pub(super) async fn interact_world_block(
        &self,
        id: i32,
        hand: i32,
        target: (i32, i32, i32),
        direction: geometry::Direction,
        hit: Vec3,
    ) -> Result<MainInteractionResult> {
        let mut attempt = UseOnAttempt::default();
        let result = match self.try_interact_world_block(id, hand, target, direction, hit, &mut attempt).await {
            Err(error) if !attempt.mutating => {
                eprintln!("{}", json!({"event":"world_interaction_refused","entity_id":id,"target":target,"reason":format!("{error:#}")}));
                MainInteractionResult::Unsupported
            }
            result => result?,
        };
        if result == MainInteractionResult::Applied { return Ok(result); }
        // BlockItem.useOn: a failed placement of an edible item starts eating.
        if result == MainInteractionResult::Rejected
            && attempt.placing.is_some_and(|stack| stack.effective_component_bytes(20).is_some())
        {
            if self.request_food_drink_use(id, hand).await? == MainInteractionResult::Rejected {
                self.report_failed_top_placement(id, hand, target, direction)?;
            }
            return Ok(result);
        }
        self.resync_used_hand(id, hand, result)?;
        // An unsupported use says nothing about what the original would answer.
        if result != MainInteractionResult::Unsupported {
            self.report_failed_top_placement(id, hand, target, direction)?;
        }
        Ok(result)
    }

    /// `handleUseItemOn`: nothing was placed on top of the highest block.
    fn report_failed_top_placement(&self, id: i32, hand: i32, target: (i32, i32, i32), direction: geometry::Direction) -> Result<()> {
        if direction != geometry::Direction::Up || target.1 < world::MAX_Y { return Ok(()); }
        let held = {
            let players = self.players.read().map_err(|_| anyhow!("player registry lock poisoned"))?;
            let Some(container) = players.containers.get(&id) else { return Ok(()) };
            container.read(|menu| menu.inventory.selected_stack(hand).cloned())??
        };
        if places_blocks(&held) { self.report_build_height(id)?; }
        Ok(())
    }

    /// The `build.tooHigh` line above the hotbar. Hidden chat does not hide it.
    pub(super) fn report_build_height(&self, id: i32) -> Result<()> {
        let message = Component::from_json(&json!({"translate":"build.tooHigh","with":[world::MAX_Y],"color":"red"}))?;
        let _ = self.entity_events.send(PlayerEvent::WorldAudience {
            recipients: Arc::new(vec![id]), packets: Arc::new(vec![main_player_damage::system_chat(&message, true)?]) });
        Ok(())
    }

    /// The `Level.mayInteract` check of `handleUseItemOn`. A refusal repeats the
    /// used slot, since the client predicted the use.
    pub(super) fn may_use_item_on(&self, id: i32, hand: i32, target: (i32, i32, i32)) -> Result<bool> {
        let (_, border) = self.dig_context()?;
        let uuid = self.players.read().map_err(|_| anyhow!("player registry lock poisoned"))?
            .registry.get(id).context("using player missing")?.profile.uuid;
        let allowed = self.may_interact(uuid, target, border)?;
        if !allowed { self.resync_used_hand(id, hand, MainInteractionResult::Rejected)?; }
        Ok(allowed)
    }

    fn resync_used_hand(&self, id: i32, hand: i32, result: MainInteractionResult) -> Result<()> {
        let players = self.players.read().map_err(|_| anyhow!("player registry lock poisoned"))?;
        let (Some(player), Some(container)) = (players.registry.get(id), players.containers.get(&id)) else {
            return Ok(());
        };
        if player.gamemode == 1 { return Ok(()); }
        container.transact(|menu| {
            // An adventure client predicts can_place_on placements itself.
            let predicted = result != MainInteractionResult::Pass
                || menu.inventory.selected_stack(hand)?.effective_component_bytes(10).is_some();
            Ok(((), if predicted { vec![menu.resync_hand_slot(hand)?] } else { vec![] }))
        })
    }

    async fn try_interact_world_block(
        &self,
        id: i32,
        hand: i32,
        target: (i32, i32, i32),
        direction: geometry::Direction,
        hit: Vec3,
        attempt: &mut UseOnAttempt,
    ) -> Result<MainInteractionResult> {
        let now=self.clock.read().map_err(|_|anyhow!("world clock poisoned"))?.game_time;
        let border = self
            .border
            .read()
            .map_err(|_| anyhow!("world border lock poisoned"))?
            .bounds(self.epoch.elapsed().as_millis() as i64);
        let border = CollisionBorder {
            min_x: border.min_x,
            min_z: border.min_z,
            max_x: border.max_x,
            max_z: border.max_z,
        };
        let mut world = self.world.write().await;
        let mut players = self
            .players
            .write()
            .map_err(|_| anyhow!("player registry lock poisoned"))?;
        let result = self.interact_world_block_locked(&mut world, &mut players, id, hand, (target, direction, hit), (now, border), attempt);
        self.drain_level_effects(&mut world, &mut players, now, border);
        result
    }

    fn interact_world_block_locked(
        &self,
        mut world: &mut WorldBackend,
        mut players: &mut LivePlayers,
        id: i32,
        hand: i32,
        (target, direction, hit): ((i32, i32, i32), geometry::Direction, Vec3),
        (now, border): (i64, CollisionBorder),
        attempt: &mut UseOnAttempt,
    ) -> Result<MainInteractionResult> {
        let Some(player) = players.registry.get(id).cloned() else {
            return Ok(MainInteractionResult::Rejected);
        };
        if player.gamemode == 3 {
            return Ok(MainInteractionResult::Pass);
        }
        if !geometry::valid_use_item_hit_location(target, hit)
            || !can_reach_block(&player, player.position, target)
        {
            return Ok(MainInteractionResult::Rejected);
        }
        let container = players
            .containers
            .get(&id)
            .context("player inventory missing")?
            .clone();
        let (stack, both_empty) = container.read(|menu| -> Result<_> {
            Ok((
                menu.inventory.selected_stack(hand)?.clone(),
                menu.inventory.selected_stack(0)?.is_empty()
                    && menu.inventory.selected_stack(1)?.is_empty(),
            ))
        })??;
        let secondary = player.metadata.flags & 0x02 != 0;
        attempt.mutating = true;
        if (!secondary||both_empty)&&players.use_redstone_block(&mut world,target,id,now,border,&self.entity_events)?{
            self.publish_use_item_on_resync(&mut world,id,target,direction)?;
            return Ok(MainInteractionResult::Applied);
        }
        attempt.mutating = false;
        let powder_owner = players.block_runtime.concrete_powder_owner()?.clone();
        let powder_operation = if player.gamemode <= 2 && !stack.is_empty() {
            Some(main_concrete_powder_placement::prepare_player_operation(
                &world, players.entity_source.as_ref().context("native placement source is absent")?,
                &players.registry, id, hand, &stack,
            )?)
        } else { None };
        let mut base_query = RuntimeInteractionWorld::new(
            &mut world,
            world::MIN_Y,
            world::MAX_Y + 1,
            border,
            |state, at| unobstructed_by_native_entities(&mut players, state, at),
        )?;
        let mut query = match powder_operation {
            Some(operation) => main_concrete_powder_placement::PowderPlanningWorld::for_player(
                &mut base_query, &powder_owner, operation),
            None => main_concrete_powder_placement::PowderPlanningWorld::for_edit(
                &mut base_query, &powder_owner),
        };
        if !query.inside_world_border(target)? {
            return Ok(MainInteractionResult::Rejected);
        }
        let result = if !secondary || both_empty {
            world_interactions::plan_use(
                target,
                geometry::horizontal_look_direction(player.position.yaw),
                &mut query,
            )?
        } else {
            InteractionResult::Pass
        };
        let (plan, used) = match result {
            InteractionResult::Plan(plan) => (plan, None),
            InteractionResult::Rejected => return Ok(MainInteractionResult::Rejected),
            InteractionResult::Unsupported(_) => return Ok(MainInteractionResult::Unsupported),
            InteractionResult::Pass => {
                if stack.is_empty() {
                    return Ok(MainInteractionResult::Pass);
                }
                // ItemStack.useOn: without mayBuild only can_place_on admits a use.
                if player.gamemode == 2
                    && !mc121_rust::blocks::breaking::tool::can_place_on_in_adventure(&stack, query.block(target)?)?
                {
                    return Ok(MainInteractionResult::Pass);
                }
                let own_block = inventory::item_default_block_state(stack.item_id);
                let Some(default) = own_block.or_else(|| placement::item_placing_state(stack.item_id)) else {
                    return Ok(MainInteractionResult::Pass);
                };
                attempt.placing = Some(stack.clone());
                let mut clicked = PlacementContext::new(
                    target,
                    direction,
                    hit,
                    player.position.pitch,
                    player.position.yaw,
                );
                clicked.secondary_use = secondary;
                clicked.replacing_clicked = true;
                let replace = placement::can_replace_with_block(
                    query.block(target)?,
                    default,
                    &clicked,
                    true,
                )?;
                let Some(replace) = replace else {
                    return Ok(MainInteractionResult::Unsupported);
                };
                let delta = direction.step();
                let at = if replace {
                    target
                } else {
                    (
                        target.0.wrapping_add(delta.0),
                        target.1.wrapping_add(delta.1),
                        target.2.wrapping_add(delta.2),
                    )
                };
                let mut context = PlacementContext::new(
                    at,
                    direction,
                    hit,
                    player.position.pitch,
                    player.position.yaw,
                );
                context.secondary_use = secondary;
                context.replacing_clicked = replace;
                if placement::can_replace_with_block(query.block(at)?, default, &context, replace)?
                    != Some(true)
                {
                    return Ok(MainInteractionResult::Rejected);
                }
                if own_block.is_none() && cannot_grow_at(stack.item_id, at, &mut query)? {
                    return Ok(MainInteractionResult::Rejected);
                }
                match world_interactions::plan_place(stack.item_id, &context, &mut query)? {
                    // Seeds, string and the other renamed BlockItems are refused.
                    InteractionResult::Plan(plan) if own_block.is_some()
                        && placement_keeps_components(&stack, &plan)? =>
                        (plan, Some(PlacementUse::new(&container, &player, hand, &stack)?)),
                    InteractionResult::Plan(_) => return Ok(MainInteractionResult::Unsupported),
                    InteractionResult::Rejected => return Ok(MainInteractionResult::Rejected),
                    InteractionResult::Unsupported(_) => {
                        return Ok(MainInteractionResult::Unsupported)
                    }
                    InteractionResult::Pass => return Ok(MainInteractionResult::Pass),
                }
            }
        };
        let powder_used = query.used_powder();
        drop(query);
        drop(base_query);
        if powder_used {
            main_concrete_powder_placement::require_player_commit(&mut world, &plan)?;
        }
        let placed = match mc121_rust::native_block_entities::PlacedComponents::for_plan(&stack, &plan) {
            Ok(placed) => placed,
            Err(error) => {
                eprintln!("{}", json!({"event":"block_item_components_refused","entity_id":id,"reason":format!("{error:#}")}));
                return Ok(MainInteractionResult::Rejected);
            }
        };
        attempt.mutating = true;
        let result = self.commit_world_interaction_resync(&mut world, &mut players, id, plan, Some((target,direction)), used);
        // A lighting error also follows the committed block write.
        if let (Some(placed), Ok(MainInteractionResult::Applied) | Err(_)) = (placed, &result) {
            players.apply_placed_components(&mut world, &placed)?;
        }
        result
    }

    pub(super) fn commit_world_interaction(
        &self,
        world: &mut WorldBackend,
        players: &mut LivePlayers,
        id: i32,
        plan: InteractionPlan,
    ) -> Result<MainInteractionResult> {
        self.commit_world_interaction_resync(world,players,id,plan,None,None)
    }

    fn commit_world_interaction_resync(
        &self, world: &mut WorldBackend, players: &mut LivePlayers, id: i32,
        plan: InteractionPlan, resync: Option<((i32,i32,i32),geometry::Direction)>,
        used: Option<PlacementUse>,
    ) -> Result<MainInteractionResult> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Ok(MainInteractionResult::Rejected);
        }
        if plan.events.iter().any(|e|match e {InteractionEvent::RequiredHook{state,hook,declaring_class,..}=>!(*hook=="setPlacedBy"&&declaring_class=="dia"&&mc121_rust::redstone::owns_placed_by(*state).unwrap_or(false)),_=>false}){return Ok(MainInteractionResult::Unsupported);}
        if let WorldBackend::Fixture(flat)=world {
            for event in &plan.events {if let InteractionEvent::Write{position,old_state,state,..}=event {
                if flat.native_block_entities().preflight_transition(*position,*old_state,*state).is_err(){return Ok(MainInteractionResult::Unsupported);}
            }}
        }
        let source_edit = match players.prepare_native_source_edit(world, &plan) {
            Ok(token) => token,
            Err(error) => {
                eprintln!("{}", json!({"event":"world_edit_refused","reason":format!("{error:#}")}));
                if resync.is_some() { return Ok(MainInteractionResult::Rejected); }
                let corrections = plan
                    .changed_positions
                    .iter()
                    .map(|p| -> Result<_> {
                        Ok(WorldUpdate::Block(BlockChange {
                            x: p.0,
                            y: p.1,
                            z: p.2,
                            state: world.block(p.0, p.1, p.2)?,
                        }))
                    })
                    .collect::<Result<Vec<_>>>()?;
                self.publish_blocks(corrections);
                return Ok(MainInteractionResult::Rejected);
            }
        };
        players.world_interactions.can_append(plan.events.len())?;
        let Some(mut changes) = commit_placement(world, &plan, used.as_ref())? else {
            return Ok(MainInteractionResult::Unsupported);
        };
        // ItemStack.useOn. The placement is complete, so a statistics owner
        // without support for this world must not undo or fail it.
        if let Some(used) = &used {
            if let Err(error) = players.gameplay.award_player_stat(id, used.uuid, used.used, 1) {
                eprintln!("{}", json!({"event":"placement_statistic_unsupported","entity_id":id,"reason":format!("{error:#}")}));
            }
        }
        players.random_block_ticks.observe_loaded(&plan)?;
        players.observe_native_source_edit(world, source_edit, !changes.is_empty())?;
        for change in &changes {
            if let WorldUpdate::Block(b) = change {
                players
                    .gameplay
                    .observe_block_change((b.x, b.y, b.z), b.state)?;
                players
                    .chunk_runtime
                    .invalidate_block_lighting((b.x, b.y, b.z))?;
            }
        }
        let lighting = players.chunk_runtime.settle_lighting(world);
        if let Some(actor)=players.registry.get(id){
            players.world_interactions.append_from_player(id,actor.position,plan.events);
        }else{ensure!(id==-1,"interaction actor disappeared");players.world_interactions.append(id,plan.events);}

        if let Some((target,direction)) = resync {
            self.publish_use_item_on_resync(world,id,target,direction)?;
        }
        match lighting {
            Ok(light) => {
                changes.extend(light);
                self.publish_blocks(changes);
                Ok(MainInteractionResult::Applied)
            }
            Err(error) => {
                // The accepted block/effect transaction remains complete. Its
                // actual light work stays pending and cannot acquire a current
                // certificate; preserve ordered publication of the block data.
                self.publish_blocks(changes);
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stone(count: i32) -> ItemStack { ItemStack::new(1, count).unwrap() }
    fn used(gamemode: i32, held: &ItemStack, hand: i32) -> PlacementUse {
        let mut menu = PlayerContainer::new();
        menu.set_hand_stack(hand, held.clone()).unwrap();
        let position = Position { x: 0.5, y: 72., z: 0.5, yaw: 0., pitch: 0., on_ground: true };
        let mut player = PlayerState::new(1, PlayerProfile::offline("Builder").unwrap(), position).unwrap();
        player.gamemode = gamemode;
        PlacementUse::new(&SharedContainer::from_container(menu).0, &player, hand, held).unwrap()
    }
    fn held(used: &PlacementUse) -> ItemStack {
        used.container.read(|menu| menu.inventory.selected_stack(used.hand).unwrap().clone()).unwrap()
    }
    fn plan(old_state: u32, state: u32) -> InteractionPlan {
        InteractionPlan {
            events: vec![InteractionEvent::Write { position: (0, 80, 0), old_state, state, flags: 11 }],
            read_set: BTreeMap::from([((0, 80, 0), old_state)]),
            ..Default::default()
        }
    }
    fn world() -> WorldBackend { WorldBackend::Fixture(FlatWorld::new(0, 1, 10, 9, 39)) }

    #[test]
    fn placement_consumes_one_item_only_without_infinite_materials() {
        for (gamemode, hand, count, left) in [(0, 0, 3, 2), (0, 1, 1, 0), (1, 0, 3, 3), (1, 1, 1, 1)] {
            let (mut world, used) = (world(), used(gamemode, &stone(count), hand));
            let changes = commit_placement(&mut world, &plan(0, 1), Some(&used)).unwrap().unwrap();
            assert_eq!((changes.len(), world.block(0, 80, 0).unwrap()), (1, 1));
            assert_eq!(held(&used).count, left, "gamemode {gamemode} hand {hand}");
        }
        let used = used(0, &stone(2), 0);
        assert_eq!(mc121_rust::player_stats::stat_names(used.used), Some(("minecraft:used", "minecraft:stone")));
    }
    /// A server with one builder at the given height, who holds a stack.
    async fn builder(folder: &Path, gamemode: i32, y: f64, held: ItemStack) -> Arc<Server> {
        let server = crate::persistence_smoke::test_server(folder).await;
        crate::persistence_smoke::join(&server, 1, "Builder");
        let mut players = server.players.write().unwrap();
        let mut player = players.registry.get(1).unwrap().clone();
        player.gamemode = gamemode;
        player.position.y = y;
        players.player_lifecycle.insert(player.profile.uuid, PlayerLifecycle::new("minecraft:overworld", gamemode).unwrap());
        players.gameplay.register_player(1, player.profile.uuid).unwrap();
        players.player_random.insert(1, LegacyRandomSource::new(90));
        players.gameplay.install_player_stats(player.profile.uuid, PlayerStats::default()).unwrap();
        players.registry.replace(player).unwrap();
        let mut menu = PlayerContainer::new();
        menu.set_hand_stack(0, held).unwrap();
        players.containers.insert(1, SharedContainer::from_container(menu).0);
        drop(players);
        server.poll_chunk_runtime().await.unwrap();
        server
    }
    /// Put a block without a player into the world.
    async fn put(server: &Server, at: (i32, i32, i32), state: u32) {
        let mut world = server.world.write().await;
        let mut players = server.players.write().unwrap();
        let old_state = world.block(at.0, at.1, at.2).unwrap();
        let plan = InteractionPlan { events: vec![InteractionEvent::Write { position: at, old_state, state, flags: 3 }],
            read_set: BTreeMap::from([(at, old_state)]), changed_positions: BTreeSet::from([at]) };
        assert_eq!(server.commit_world_interaction(&mut world, &mut players, -1, plan).unwrap(), MainInteractionResult::Applied);
    }
    fn count(server: &Server) -> i32 {
        server.players.read().unwrap().containers[&1].read(|menu| menu.inventory.selected_stack(0).unwrap().count).unwrap()
    }
    /// `can_place_on` for one block: one predicate with a direct holder set.
    fn placeable_on(mut stack: ItemStack, block: &str) -> ItemStack {
        let id = mc121_rust::loot::facts::facts().registries.block.iter().position(|name| name == block).unwrap();
        let mut value = Writer::new();
        value.varint(1).bool(true).varint(2).varint(id as i32).bool(false).bool(false).bool(true);
        mc121_rust::loot::enchant::set_component(&mut stack, 10, value.into_inner());
        stack
    }

    #[tokio::test]
    async fn an_adventure_player_places_only_on_the_listed_block() {
        for (held, placed) in [
            (stone(3), false),
            (placeable_on(stone(3), "minecraft:dirt"), false),
            (placeable_on(stone(3), "minecraft:grass_block"), true),
            (placeable_on(ItemStack::new(item("white_concrete_powder"), 3).unwrap(), "minecraft:grass_block"), true),
        ] {
            let folder = crate::persistence_smoke::scratch("adventure-placement");
            let server = builder(&folder, 2, 64., held.clone()).await;
            let result = server.interact_world_block(1, 0, (10, 63, 8), geometry::Direction::Up, Vec3::new(10.5, 64., 8.5)).await.unwrap();
            assert_eq!(result == MainInteractionResult::Applied, placed, "{held:?}");
            assert_eq!(server.world.write().await.block(10, 64, 8).unwrap() != 0, placed);
            assert_eq!(count(&server), if placed { 2 } else { 3 });
            std::fs::remove_dir_all(folder).unwrap();
        }
    }
    #[tokio::test]
    async fn an_adventure_player_empties_a_bucket_only_on_the_listed_block() {
        let water = ItemStack::new(item("water_bucket"), 1).unwrap();
        for (held, emptied) in [
            (water.clone(), false),
            (placeable_on(water.clone(), "minecraft:dirt"), false),
            (placeable_on(water, "minecraft:grass_block"), true),
        ] {
            let folder = crate::persistence_smoke::scratch("adventure-bucket");
            let server = builder(&folder, 2, 64., held.clone()).await;
            {
                let mut players = server.players.write().unwrap();
                let mut player = players.registry.get(1).unwrap().clone();
                player.position.pitch = 90.;
                players.registry.replace(player).unwrap();
            }
            let result = server.use_bucket_item(1, 0).await.unwrap();
            assert_eq!(result, if emptied { MainInteractionResult::Applied } else { MainInteractionResult::Rejected }, "{held:?}");
            assert_eq!(server.world.write().await.block(8, 64, 8).unwrap() != 0, emptied);
            let left = server.players.read().unwrap().containers[&1]
                .read(|menu| menu.inventory.selected_stack(0).unwrap().item_id).unwrap();
            assert_eq!(left, item(if emptied { "bucket" } else { "water_bucket" }));
            std::fs::remove_dir_all(folder).unwrap();
        }
    }
    #[tokio::test]
    async fn a_block_on_the_highest_block_reports_the_limit() {
        for (held, direction, y, told) in [
            (stone(1), geometry::Direction::Up, world::MAX_Y, true),
            (ItemStack::new(item("lava_bucket"), 1).unwrap(), geometry::Direction::Up, world::MAX_Y, true),
            (ItemStack::new(item("milk_bucket"), 1).unwrap(), geometry::Direction::Up, world::MAX_Y, false),
            (ItemStack::empty(), geometry::Direction::Up, world::MAX_Y, false),
            // Placed beside the highest block, and refused below the limit.
            (stone(1), geometry::Direction::East, world::MAX_Y, false),
            (placeable_on(stone(1), "minecraft:dirt"), geometry::Direction::Up, world::MAX_Y - 1, false),
        ] {
            let folder = crate::persistence_smoke::scratch("too-high");
            let server = builder(&folder, 2, f64::from(y), held.clone()).await;
            put(&server, (10, y, 8), 1).await;
            let mut events = server.entity_events.subscribe();
            server.interact_world_block(1, 0, (10, y, 8), direction, Vec3::new(10.5, f64::from(y) + 0.5, 8.5)).await.unwrap();
            let lines = crate::persistence_smoke::received(&mut events).into_iter()
                .filter(|(_, packets)| packets[0].id == 0x6c).collect::<Vec<_>>();
            assert_eq!(lines.len(), usize::from(told), "{held:?} {direction:?} {y}");
            // An overlay message.
            if told { assert_eq!((&lines[0].0, lines[0].1[0].payload.last()), (&vec![1], Some(&1))); }
            std::fs::remove_dir_all(folder).unwrap();
        }
    }
    fn item(name: &str) -> i32 { (0..2000).find(|id| inventory::item_name(*id) == Some(name)).unwrap() }
    #[test]
    fn refused_placement_changes_neither_stack_nor_world() {
        let (mut world, used) = (world(), used(0, &stone(3), 0));
        assert!(commit_placement(&mut world, &plan(9, 1), Some(&used)).is_err());
        assert_eq!((held(&used), world.block(0, 80, 0).unwrap()), (stone(3), 0));
        used.container.transact(|menu| Ok((menu.set_hand_stack(0, stone(1))?, vec![]))).unwrap();
        assert!(commit_placement(&mut world, &plan(0, 1), Some(&used)).unwrap().is_none());
        assert_eq!((held(&used), world.block(0, 80, 0).unwrap()), (stone(1), 0));
    }
    #[test]
    fn a_corrected_hand_slot_repeats_the_unchanged_stack() {
        let mut menu = PlayerContainer::new();
        menu.set_hand_stack(1, stone(5)).unwrap();
        menu.broadcast_changes().unwrap();
        let packet = menu.resync_hand_slot(1).unwrap();
        assert_eq!((packet.id, &packet.payload), (0x15, &menu.inventory.set_slot_payload(45).unwrap()));
        assert!(menu.broadcast_changes().unwrap().is_empty());
    }
    #[test]
    fn stacks_whose_components_the_block_would_lose_are_refused() {
        let mut named = stone(1);
        mc121_rust::loot::enchant::set_component(&mut named, 16, vec![3]);
        assert!(placement_keeps_components(&named, &plan(0, 1)).unwrap());
        let chest = InteractionPlan {
            events: vec![InteractionEvent::CreateBlockEntity(placement::PlannedBlockEntity {
                position: (0, 80, 0), state: 1, type_name: "chest" })],
            ..Default::default()
        };
        assert!(!placement_keeps_components(&named, &chest).unwrap());
        assert!(placement_keeps_components(&stone(1), &chest).unwrap());
    }
}
