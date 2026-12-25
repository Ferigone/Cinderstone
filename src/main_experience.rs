//! Real XP-orb owner using the shared native entity index and inherited physics.
use super::main_pressure_plate_entities::MainPressurePlateEntities;
use super::*;
use mc121_rust::{
    entity::{EntityMotionTracker, MotionTrackingOptions},
    entity_base,
    entity_move::{self, EntityMoveContext, MovementEmission, MoverType, ProfileEvent},
    entity_state::EntityPhysicalState,
    equipment::EquipmentSlot,
    experience::{self, ExperienceOrbState, ExperienceOrbWorld, FollowingPlayer, SavedExperienceOrb},
    fluid_physics::{FluidKind, FluidWorld, RuntimeFluidWorld},
    item_entity::FullItemWorld,
    item_host::RuntimeGameplayHooks,
    item_use::JdkMathRandom,
    runtime_entity_index::{EntityHandle, EntityKind, RuntimeEntityIndex},
    runtime_item_world::{ItemWorldFacts, RuntimeItemEffect, RuntimeItemHost, RuntimeItemWorld},
};

#[derive(Clone)]
struct NativeOrb {
    state: ExperienceOrbState,
    random: LegacyRandomSource,
    handle: Option<EntityHandle>,
    tracker: EntityMotionTracker,
    metadata: EntityPhysicalState,
    seen: BTreeSet<i32>,
    insertion: u64,
}
#[derive(Clone, Default)]
pub(super) struct MainExperienceRuntime {
    orbs: BTreeMap<i32, NativeOrb>,
    next_insertion: u64,
    revision: u64,
    pickup_delay: BTreeMap<i32, i32>,
    last_level_up: BTreeMap<i32, i32>,
    last_sent_experience: BTreeMap<i32, i32>,
}
impl MainExperienceRuntime {
    /// ServerPlayer constructor's actual lastSentExp field (aqv.cR). The
    /// enchanting override later writes -1 through this same retained entry.
    pub(super) fn initialize_player_cache(&mut self, id: i32) {
        self.last_sent_experience.insert(id, -99_999_999);
    }
    pub(super) fn last_sent_experience_mut(&mut self, id: i32) -> Result<&mut i32> {
        self.last_sent_experience.get_mut(&id)
            .context("actual player last-sent-experience owner missing")
    }
    pub(super) fn snapshot(&self) -> Result<Vec<SavedExperienceOrb>> {
        let mut values = self.orbs.values().filter(|o| !o.state.removed).collect::<Vec<_>>();
        values.sort_by_key(|o| o.insertion);
        values.into_iter().map(|o| {
            o.state.validate()?;
            let mut state = o.state.clone();
            state.following_player = None;
            Ok(SavedExperienceOrb { state, random_state48: o.random.state48() })
        }).collect()
    }
    pub(super) fn restore(saved: Vec<SavedExperienceOrb>, items: &mut RuntimeEntities) -> Result<Self> {
        items.validate_experience_orb_registration_batch(saved.iter().map(|o| o.state.entity_id))?;
        let mut runtime = Self::default();
        for record in saved {
            record.state.validate()?;
            let random = record.restore_random()?;
            let mut state = record.state;
            state.following_player = None;
            let handle = items.register_experience_orb(state.entity_id, state.position_vec())?;
            runtime.insert(state, random, Some(handle))?;
        }
        Ok(runtime)
    }
    fn insert(&mut self, state: ExperienceOrbState, random: LegacyRandomSource, handle: Option<EntityHandle>) -> Result<()> {
        ensure!(!self.orbs.contains_key(&state.entity_id), "duplicate native XP orb ID");
        let tracker = EntityMotionTracker::with_options(state.entity_id, state.position, state.velocity,
            MotionTrackingOptions { update_interval: 20, track_delta: true, track_head: false })?;
        self.next_insertion = self.next_insertion.checked_add(1).context("XP insertion order exhausted")?;
        self.orbs.insert(state.entity_id, NativeOrb { metadata: state.physical.clone(), state, random,
            handle, tracker, seen: BTreeSet::new(), insertion: self.next_insertion });
        Ok(())
    }
    pub(super) fn max_entity_id(&self) -> Option<i32> { self.orbs.keys().next_back().copied() }
    pub(super) fn bounds(&self, handle: EntityHandle) -> Option<Aabb> {
        self.orbs.get(&handle.id).filter(|o| o.handle == Some(handle) && !o.state.removed).map(|o| o.state.bounds)
    }
    pub(super) fn physical(&self, handle: EntityHandle) -> Option<&EntityPhysicalState> {
        self.orbs.get(&handle.id).filter(|o|o.handle==Some(handle)&&!o.state.removed).map(|o|&o.state.physical)
    }
    pub(super) fn count(&self) -> usize { self.orbs.len() }
    pub(super) fn physical_states(&self) -> impl Iterator<Item = &EntityPhysicalState> {
        self.orbs.values().filter(|o| !o.state.removed).map(|o| &o.state.physical)
    }
    pub(super) fn begin_player_tick(&mut self, id: i32) {
        if let Some(delay) = self.pickup_delay.get_mut(&id) { if *delay > 0 { *delay -= 1; } }
    }
    /// The new `ServerPlayer` of a respawn: no pickup delay, no last level-up
    /// sound, and `restoreFrom` asks for the experience packet.
    pub(super) fn start_new_life(&mut self, id: i32) {
        self.pickup_delay.remove(&id); self.last_level_up.remove(&id); self.last_sent_experience.insert(id, -1);
    }
    pub(super) fn forget_player(&mut self, id: i32) {
        self.pickup_delay.remove(&id); self.last_level_up.remove(&id); self.last_sent_experience.remove(&id);
        for orb in self.orbs.values_mut() { orb.seen.remove(&id); }
    }
    pub(super) fn publish_one(
        &mut self, handle: EntityHandle, registry: &EntityRegistry,
        observers: &BTreeMap<i32, TrackingObserver>, transports: &BTreeMap<i32, SessionChunkTransport>,
        events: &broadcast::Sender<PlayerEvent>,
    ) -> Result<()> {
        let Some(orb) = self.orbs.get_mut(&handle.id).filter(|o| o.handle == Some(handle)) else { return Ok(()); };
        let p = orb.state.position_vec();
        let chunk = ((p.x.floor() as i32).div_euclid(16), (p.z.floor() as i32).div_euclid(16));
        let mut next = BTreeSet::new();
        for (&id, observer) in observers {
            let target = entity_tracking::TrackingTarget { entity_id: handle.id, position: p,
                base_range_blocks: 6 * 16, indirect_passenger_ranges_chunks: &[], broadcast_allowed: true };
            if registry.get(id).is_some()
                && transports.get(&id).is_some_and(|t| t.entity_chunk_sent(chunk))
                && entity_tracking::within_tracking_range(*observer, target) { next.insert(id); }
        }
        for id in orb.seen.difference(&next) { emit(events, vec![*id], vec![experience::remove_packet(&[handle.id])]); }
        for id in next.difference(&orb.seen) {
            let mut packets = vec![orb.state.spawn_packet(orb.tracker.spawn_position())?];
            let mask = orb.metadata.generic_non_default_mask();
            if let Some(packet) = mc121_rust::metadata::encode_values(handle.id, &orb.metadata.generic_metadata_values(mask))? { packets.push(packet); }
            packets.push(entity::velocity_packet(handle.id, orb.tracker.spawn_velocity())?);
            emit(events, vec![*id], packets);
        }
        orb.seen = next;
        let dirty = orb.state.metadata_dirty;
        let mut packets = orb.tracker.tick_with_velocity(orb.state.position, orb.state.velocity, dirty != 0, orb.state.has_impulse)?;
        if dirty != 0 {
            if let Some(packet) = mc121_rust::metadata::encode_values(handle.id, &orb.state.generic_metadata_values(dirty))? { packets.push(packet); }
            orb.metadata = orb.state.physical.clone();
        }
        if orb.state.hurt_marked { packets.push(entity::velocity_packet(handle.id, orb.state.velocity)?); }
        orb.state.metadata_dirty = 0; orb.state.has_impulse = false; orb.state.hurt_marked = false;
        emit(events, orb.seen.iter().copied().collect(), packets);
        Ok(())
    }
    fn remove(&mut self, id: i32, items: &mut RuntimeEntities, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        if let Some(orb) = self.orbs.remove(&id) {
            if let Some(handle) = orb.handle { items.remove_experience_orb(handle)?; }
            emit(events, orb.seen.into_iter().collect(), vec![experience::remove_packet(&[id])]);
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(())
    }
}

fn emit(events: &broadcast::Sender<PlayerEvent>, recipients: Vec<i32>, packets: Vec<Packet>) {
    if !recipients.is_empty() && !packets.is_empty() {
        let _ = events.send(PlayerEvent::WorldAudience { recipients: Arc::new(recipients), packets: Arc::new(packets) });
    }
}

pub(super) struct PreparedFurnaceExperience {
    staged: MainExperienceRuntime,
    expected_revision: u64,
    new_ids: Vec<i32>,
    world_before: u64,
    world_after: LegacyRandomSource,
    math_before: u64,
    math_after: LegacyRandomSource,
    deliveries: Vec<(Vec<i32>, Vec<Packet>)>,
}
impl PreparedFurnaceExperience {
    pub(super) fn commit(self, players: &mut LivePlayers, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        self.commit_parts(&mut players.experience_runtime, &mut players.item_runtime,
            players.math_random.as_ref().context("actual Math.random owner missing")?, events)
    }
    pub(super) fn commit_parts(mut self, runtime: &mut MainExperienceRuntime, items: &mut RuntimeEntities,
        math: &JdkMathRandom, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        ensure!(runtime.revision == self.expected_revision, "XP state changed after reward preparation");
        ensure!(items.world_random_state48() == self.world_before, "Level RNG changed after XP preparation");
        items.validate_experience_orb_registration_batch(self.new_ids.iter().copied())?;
        math.with_random(|actual| {
            ensure!(actual.state48() == self.math_before, "Math.random changed after XP preparation");
            for id in &self.new_ids {
                let orb = self.staged.orbs.get_mut(id).context("prepared XP entity missing")?;
                orb.handle = Some(items.register_experience_orb(*id, orb.state.position_vec())?);
            }
            *items.world_random_mut() = self.world_after;
            *actual = self.math_after;
            self.staged.revision = runtime.revision.wrapping_add(1);
            *runtime = self.staged;
            for (recipients, packets) in self.deliveries { emit(events, recipients, packets); }
            Ok(())
        })
    }
}

fn require_native_experience_world(world: &WorldBackend, players: &LivePlayers) -> Result<()> {
    players.gameplay.require_supported_floor()?;
    ensure!(matches!(world, WorldBackend::Fixture(_)), "native XP requires an owned native world");
    players.entity_source.as_ref().context("native XP source missing")?.require_owned_callback_world(world)
}

/// Where the player who takes the output gets its experience.
fn furnace_award_position(world: &WorldBackend, players: &LivePlayers, id: i32) -> Result<Vec3> {
    require_native_experience_world(world, players)?;
    let player = players.registry.get(id).context("XP actor missing")?;
    ensure!(players.native_body_ready.contains(&id), "XP actor body is not FULL-ready");
    Ok(Vec3::new(player.position.x, player.position.y, player.position.z))
}

/// The awards of an output that is thrown at once, so that the item can follow
/// them on the same level random. Returns the advanced `Math.random` as well.
pub(super) fn stage_furnace_experience(
    world: &WorldBackend, players: &mut LivePlayers, id: i32,
    rewards: &[mc121_rust::furnace::FurnaceRecipeReward], entities: &AtomicI32,
) -> Result<(main_block_break::StagedDrops, LegacyRandomSource)> {
    let at = furnace_award_position(world, players, id)?;
    let mut staged = main_block_break::StagedDrops::new(players, entities.load(Ordering::Acquire))?;
    let mut math_random = players.math_random.as_ref().context("actual Math.random owner missing")?
        .with_random(|r| Ok(r.clone()))?;
    for reward in rewards {
        let amount = experience::recipe_experience(reward.count, reward.experience, || Ok(math_random.next_f64()))?;
        staged.award(players, at, amount)?;
    }
    Ok((staged, math_random))
}

pub(super) fn prepare_furnace_experience(
    world: &mut WorldBackend, players: &mut LivePlayers, id: i32,
    rewards: &[mc121_rust::furnace::FurnaceRecipeReward], entities: &AtomicI32,
) -> Result<PreparedFurnaceExperience> {
    let at = furnace_award_position(world, players, id)?;
    let index = players.item_runtime.prepare_experience_index()?;
    let level_random = players.item_runtime.world_random_mut().clone();
    let math_random = players.math_random.as_ref().context("actual Math.random owner missing")?
        .with_random(|r| Ok(r.clone()))?;
    prepare_furnace_experience_at(players, at, rewards,
        || Ok(entities.fetch_add(1, Ordering::Relaxed)), index, level_random, math_random)
}

fn prepare_furnace_experience_at(
    players: &mut LivePlayers, at: Vec3,
    rewards: &[mc121_rust::furnace::FurnaceRecipeReward],
    mut next_entity_id: impl FnMut() -> Result<i32>, mut index: RuntimeEntityIndex, mut level_random: LegacyRandomSource,
    mut math_random: LegacyRandomSource,
) -> Result<PreparedFurnaceExperience> {
    ensure!(at.x.is_finite() && at.y.is_finite() && at.z.is_finite(), "nonfinite XP award position");
    let mut staged = players.experience_runtime.clone();
    let world_before = level_random.state48();
    let math_before = math_random.state48();
    let mut new_ids = Vec::new();
    let mut deliveries = Vec::new();
    for reward in rewards {
        let amount = experience::recipe_experience(reward.count, reward.experience, || Ok(math_random.next_f64()))?;
        prepare_native_experience_amount(players, at, amount, &mut staged, &mut next_entity_id,
            &mut index, &mut level_random, &mut new_ids, &mut deliveries)?;
    }
    players.item_runtime.validate_experience_orb_registration_batch(new_ids.iter().copied())?;
    Ok(PreparedFurnaceExperience { staged, expected_revision: players.experience_runtime.revision,
        new_ids, world_before, world_after: level_random, math_before, math_after: math_random, deliveries })
}

/// One genuine integer ExperienceOrb.award call. Furnace rounding stays at its
/// existing caller; this shared path never reads or draws global Math.random.
fn prepare_native_experience_amount(
    players: &LivePlayers, at: Vec3, mut remaining: i32,
    staged: &mut MainExperienceRuntime, next_entity_id: &mut impl FnMut() -> Result<i32>,
    index: &mut RuntimeEntityIndex, level_random: &mut LegacyRandomSource,
    new_ids: &mut Vec<i32>, deliveries: &mut Vec<(Vec<i32>, Vec<Packet>)>,
) -> Result<()> {
    ensure!(at.x.is_finite() && at.y.is_finite() && at.z.is_finite(), "nonfinite XP award position");
    while remaining > 0 {
        let value = experience::experience_value(remaining); remaining -= value;
        let group = level_random.next_bounded_i32(40)?;
        let candidates = index.query(experience::award_bounds(at), Some(EntityKind::ExperienceOrb), |h| {
            Ok(staged.orbs.get(&h.id).filter(|o| !o.state.removed && o.state.can_merge_with(group, value)).map(|o| o.state.bounds))
        })?;
        if let Some(handle) = candidates.first() {
            let orb = staged.orbs.get_mut(&handle.id).context("XP merge owner missing")?;
            orb.state.count = orb.state.count.wrapping_add(1); orb.state.age = 0;
        } else {
            let entity_id = next_entity_id()?;
            ensure!(entity_id > 0 && entity_id < i32::MAX, "entity ID exhausted");
            let mut random = random_seed::create_random()?;
            let state = ExperienceOrbState::new(entity_id, at, value, &mut random)?;
            index.register(entity_id, EntityKind::ExperienceOrb, at, false,
                |_| players.item_runtime.experience_visibility_at(at))?;
            staged.insert(state, random, None)?;
            let orb = staged.orbs.get_mut(&entity_id).context("prepared new XP orb missing")?;
            let chunk = ((at.x.floor() as i32).div_euclid(16), (at.z.floor() as i32).div_euclid(16));
            for (&viewer, observer) in &players.observers {
                let target = entity_tracking::TrackingTarget { entity_id, position: at,
                    base_range_blocks: 96, indirect_passenger_ranges_chunks: &[], broadcast_allowed: true };
                if players.chunk_transports.get(&viewer).is_some_and(|t|t.entity_chunk_sent(chunk))
                    && entity_tracking::within_tracking_range(*observer,target) { orb.seen.insert(viewer); }
            }
            let packets = vec![orb.state.spawn_packet(orb.tracker.spawn_position())?,
                entity::velocity_packet(entity_id, orb.tracker.spawn_velocity())?];
            deliveries.push((orb.seen.iter().copied().collect(),packets));
            new_ids.push(entity_id);
        }
    }
    Ok(())
}

/// One integer award at its source event, backed by the actual XP/index owners.
/// There is no furnace reward identity and no global-Math owner in this token.
#[derive(Clone)]
pub(super) struct PreparedNativeExperience {
    staged: MainExperienceRuntime,
    expected_revision: u64,
    new_ids: Vec<i32>,
    expected_handles: BTreeMap<i32, EntityHandle>,
    registered_handles: BTreeMap<i32, EntityHandle>,
    world_before: u64,
    world_after: LegacyRandomSource,
    deliveries: Vec<(Vec<i32>, Vec<Packet>)>,
}
impl PreparedNativeExperience {
    pub(super) fn registration_states(&self) -> impl Iterator<Item = &ExperienceOrbState> + '_ {
        self.new_ids.iter().map(|id| &self.staged.orbs.get(id)
            .expect("prepared native XP state retained").state)
    }
    pub(super) fn expected_registration_handle(&self, id: i32) -> Option<EntityHandle> {
        self.expected_handles.get(&id).copied()
    }
    /// Bind only the real Registered{kind:ExperienceOrb} event from the mixed
    /// native batch. Its index generation must equal the staged source order.
    pub(super) fn attach_registered(&mut self, id: i32, handle: EntityHandle) -> Result<()> {
        ensure!(self.expected_handles.get(&id).copied() == Some(handle),
            "native XP registration differs from its prepared source handle");
        ensure!(!self.registered_handles.contains_key(&id), "native XP registration repeated");
        self.registered_handles.insert(id, handle);
        Ok(())
    }
    fn rebind_existing_handles(&mut self, runtime: &MainExperienceRuntime) -> Result<()> {
        for (id, orb) in &mut self.staged.orbs {
            if !self.expected_handles.contains_key(id) {
                orb.handle = runtime.orbs.get(id).context("prior native XP owner missing")?.handle;
            }
        }
        Ok(())
    }
    /// Mixed-batch publication owns actual index/tick registration and the one
    /// final Level RNG. Install this award's XP state at its source boundary,
    /// after binding every one of its new registered handles. Merge-only and
    /// zero awards still have a real checkpoint and ordered delivery boundary.
    pub(super) fn commit_registered_parts(mut self, runtime: &mut MainExperienceRuntime,
        events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        ensure!(runtime.revision == self.expected_revision, "XP state changed before mixed award checkpoint");
        ensure!(self.registered_handles == self.expected_handles,
            "mixed XP award has unregistered source entities");
        self.rebind_existing_handles(runtime)?;
        for (id, handle) in &self.registered_handles {
            self.staged.orbs.get_mut(id).context("registered native XP state missing")?.handle = Some(*handle);
        }
        self.staged.revision = runtime.revision.wrapping_add(1);
        *runtime = self.staged;
        for (recipients, packets) in self.deliveries { emit(events, recipients, packets); }
        Ok(())
    }
    /// Commit at this exact award boundary, after only its source predecessors.
    /// The caller owns the shared entity counter and has applied the preceding
    /// getExperienceAmount draw/drop state to the actual Level RNG. Later
    /// drops cannot be committed first without changing index encounter order.
    pub(super) fn commit_parts(mut self, runtime: &mut MainExperienceRuntime,
        items: &mut RuntimeEntities, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        ensure!(runtime.revision == self.expected_revision, "XP state changed after integer award preparation");
        ensure!(items.world_random_state48() == self.world_before, "Level RNG changed before integer XP award");
        items.validate_experience_orb_registration_batch(self.new_ids.iter().copied())?;
        self.rebind_existing_handles(runtime)?;
        let mut index = items.prepare_experience_index()?;
        for id in &self.new_ids {
            let at = self.staged.orbs.get(id).context("prepared integer XP entity missing")?.state.position_vec();
            let handle = index.register(*id, EntityKind::ExperienceOrb, at, false,
                |_| items.experience_visibility_at(at))?;
            ensure!(self.expected_handles.get(id).copied() == Some(handle),
                "shared index source order changed before integer XP award");
        }
        for id in self.new_ids.clone() {
            let at = self.staged.orbs.get(&id).expect("validated integer XP entity").state.position_vec();
            let handle = items.register_experience_orb(id, at)?;
            self.attach_registered(id, handle)?;
        }
        *items.world_random_mut() = self.world_after.clone();
        self.commit_registered_parts(runtime, events)
    }
}

/// Cloneable transaction-local XP proposals for repeated synchronous onTake.
/// This creates no additional live inventory/index/RNG owner. Award updates
/// the caller's one staged index/Level RNG; tokens retain its read-only states.
#[derive(Clone)]
pub(super) struct NativeMenuExperienceStage {
    staged: MainExperienceRuntime,
    awards: Vec<PreparedNativeExperience>,
}
impl NativeMenuExperienceStage {
    pub(super) fn new(players: &LivePlayers) -> Result<Self> {
        players.gameplay.require_supported_floor()?;
        Ok(Self { staged: players.experience_runtime.clone(), awards: Vec::new() })
    }
    pub(super) fn award_count(&self) -> usize { self.awards.len() }
    pub(super) fn awards(&self) -> &[PreparedNativeExperience] { &self.awards }
    /// Use the actual locked players for visibility, observers and sent chunks.
    /// On failure discard this stage together with the passed staging owners;
    /// no real orb/index/RNG has been installed or published.
    pub(super) fn award(&mut self, players: &LivePlayers, amount: i32, at: Vec3,
        next_entity_id: &mut i32, index: &mut RuntimeEntityIndex,
        level_random: &mut LegacyRandomSource) -> Result<()> {
        players.gameplay.require_supported_floor()?;
        let expected_revision = self.staged.revision;
        let world_before = level_random.state48();
        let mut new_ids = Vec::new();
        let mut deliveries = Vec::new();
        prepare_native_experience_amount(players, at, amount, &mut self.staged, &mut || {
            let id = *next_entity_id;
            ensure!(id > 0 && id < i32::MAX, "entity ID exhausted");
            *next_entity_id = id + 1;
            Ok(id)
        }, index, level_random, &mut new_ids, &mut deliveries)?;
        players.item_runtime.validate_experience_orb_registration_batch(new_ids.iter().copied())?;
        let expected_handles = new_ids.iter().map(|id| {
            let entry = index.by_id(*id).context("prepared XP index entry missing")?;
            ensure!(entry.kind == EntityKind::ExperienceOrb, "prepared XP index kind changed");
            Ok((*id, entry.handle))
        }).collect::<Result<BTreeMap<_, _>>>()?;
        self.staged.revision = expected_revision.wrapping_add(1);
        self.awards.push(PreparedNativeExperience { staged: self.staged.clone(), expected_revision,
            new_ids, expected_handles, registered_handles: BTreeMap::new(),
            world_before, world_after: level_random.clone(), deliveries });
        Ok(())
    }
    /// Consume each token at its recorded synchronous source award event.
    /// This is deliberately not an end-of-click batch publication API.
    pub(super) fn into_awards(self) -> Vec<PreparedNativeExperience> { self.awards }
}

/// The callbacks of a moving orb. Mending belongs to its pickup, not to this.
struct OrbServices<'a> {
    items: &'a mut RuntimeEntities,
    hooks: MainPressurePlateEntities<'a>,
    handle: EntityHandle,
}
impl RuntimeItemHost for OrbServices<'_> {
    fn pressure_plate_inside(&mut self, world: &mut WorldBackend,
        state: &mut EntityPhysicalState, position: (i32,i32,i32), block_state: u32,
    ) -> Result<()> {
        self.hooks.pressure_plate_inside(world, state, self.handle,
            EntityKind::ExperienceOrb, position, block_state, self.items)
    }
    fn fluid_shape(&mut self, world: &mut WorldBackend, position: (i32,i32,i32),
        fluid: mc121_rust::fluid_physics::FluidState,
    ) -> Result<geometry::VoxelShape> { self.hooks.fluid_shape(world, position, fluid) }
    fn rain_exposure(&mut self, world: &mut WorldBackend, state: &EntityPhysicalState) -> Result<bool> {
        self.hooks.rain_exposure(world, state)
    }
    fn position_changed(&mut self, state: &EntityPhysicalState) -> Result<()> {
        if !state.removed { self.items.move_experience_orb(self.handle, state.position_vec())?; }
        Ok(())
    }
    fn profile(&mut self, event: ProfileEvent) {
        RuntimeGameplayHooks::profile(&mut self.hooks, event);
    }
    fn effect(&mut self, state: &EntityPhysicalState, effect: RuntimeItemEffect) -> Result<()> {
        match effect {
            RuntimeItemEffect::HitGround { affected_block } => {
                self.hooks.hit_ground(state, affected_block)
            }
            RuntimeItemEffect::Sound { sound, volume, pitch } => {
                let packet = mc121_rust::item_effects::sound_packet(sound, state.position_vec(), volume, pitch, self.items.next_sound_seed()?);
                let recipients = self.hooks.registry.snapshot().into_iter().filter(|p| packet.in_range(Vec3::new(p.position.x,p.position.y,p.position.z),true)).map(|p|p.entity_id).collect();
                emit(self.hooks.events, recipients, vec![packet.packet]); Ok(())
            }
            RuntimeItemEffect::Base(entity_base::BaseEffect::DiscardBelowWorld) => Ok(()),
            RuntimeItemEffect::Base(entity_base::BaseEffect::MeltFrozen { position, event, data }) => {
                let origin=Vec3::new(f64::from(position.0),f64::from(position.1),f64::from(position.2));
                let recipients=self.hooks.registry.snapshot().iter().filter(|p|Vec3::new(p.position.x,p.position.y,p.position.z).subtract(origin).length_squared()<4096.).map(|p|p.entity_id).collect();
                emit(self.hooks.events, recipients,
                    vec![mc121_rust::item_effects::level_event_packet(event,position,data,false)]); Ok(())
            }
            _ => bail!("unported native XP base effect"),
        }
    }
    fn entity_damage(&mut self, _: &EntityPhysicalState, _: &ItemStack, _: i32, _: Option<i32>) -> Result<()> { bail!("XP must not use ItemEntity damage hooks") }
    fn discarded(&mut self, _: &EntityPhysicalState, _: &ItemStack, _: i32) -> Result<()> { bail!("XP must not use ItemEntity discard hooks") }
}

fn following_player(p: &PlayerState) -> Option<FollowingPlayer> {
    let dimensions = player_physics::player_dimensions(p.metadata.pose, 1.).ok()?;
    Some(FollowingPlayer { entity_id: p.entity_id, position: Vec3::new(p.position.x,p.position.y,p.position.z),
        eye_height: dimensions.eye_height, spectator: p.gamemode == 3,
        dead: !matches!(p.entity_data.get(9),Some(MetadataValue::Float(v))if *v>0.) })
}
/// `EntityGetter.getNearestPlayer`: only spectators are left out. A dead player
/// stays in the level until the body vanishes, and the orb then drops the target.
fn nearest_player(registry: &EntityRegistry, at: Vec3, radius: f64) -> Option<FollowingPlayer> {
    let mut distance = radius*radius; let mut result = None;
    for p in registry.snapshot().iter().filter(|p| !p.removed) {
        if let Some(p) = following_player(p).filter(|p| !p.spectator) {
            let d = p.position.subtract(at).length_squared();
            if d < distance { distance=d; result=Some(p); }
        }
    }
    result
}

struct OrbWorld<'a> {
    world: &'a mut WorldBackend,
    services: OrbServices<'a>,
    others: &'a mut BTreeMap<i32, NativeOrb>,
    facts: ItemWorldFacts,
}
impl<'w> OrbWorld<'w> {
    fn provider<'a>(&'a mut self, s: &EntityPhysicalState, random: &'a mut LegacyRandomSource) -> Result<RuntimeItemWorld<'a, LegacyRandomSource, OrbServices<'w>>> {
        RuntimeItemWorld::new_experience_orb(self.world, s, random, &mut self.services, self.facts, &[])
    }
    fn following(&self, id: i32) -> Option<FollowingPlayer> {
        following_player(self.services.hooks.registry.get(id)?)
    }
}
impl ExperienceOrbWorld for OrbWorld<'_> {
    fn base_tick(&mut self, orb: &mut ExperienceOrbState, random: &mut LegacyRandomSource) -> Result<()> {
        let mut provider = self.provider(&orb.physical, random)?;
        let health = &mut orb.health;
        entity_base::base_tick(&mut orb.physical, &mut provider, |s,_,_,amount| {
            s.hurt_marked = true; *health = (*health as f32 - amount) as i32;
            if *health <= 0 { s.removed = true; } Ok(true)
        })
    }
    fn lava_at_block(&mut self, orb: &ExperienceOrbState) -> Result<bool> {
        Ok(RuntimeFluidWorld { world: self.world }.fluid(orb.block_position)?.kind == FluidKind::Lava)
    }
    fn no_collision(&mut self, orb: &ExperienceOrbState) -> Result<bool> {
        let mut collision = RuntimeCollision::new(self.world, CollisionActor { entity_id: orb.entity_id, position: orb.position_vec() }, &[], self.facts.border);
        player_physics::no_collision(&mut collision, player_physics::CollisionQuery { actor_id: orb.entity_id,
            bounds: orb.bounds, context: EntityCollisionContext { bottom_y:orb.position.y,descending:false,
                fall_distance:orb.fall_distance,is_falling_block:false,can_walk_on_powder_snow:false } })
    }
    fn move_towards_closest_space(&mut self, orb: &mut ExperienceOrbState, random: &mut LegacyRandomSource) -> Result<()> {
        let point = Vec3::new(orb.position.x,(orb.bounds.min_y+orb.bounds.max_y)/2.,orb.position.z);
        let mut provider = self.provider(&orb.physical, random)?;
        mc121_rust::item_entity::move_towards_closest_space(&mut orb.physical, point, &mut provider)
    }
    fn nearest_player(&mut self, orb: &ExperienceOrbState, radius: f64) -> Result<Option<FollowingPlayer>> {
        Ok(nearest_player(&self.services.hooks.registry, orb.position_vec(), radius))
    }
    fn player(&mut self, id: i32) -> Result<Option<FollowingPlayer>> { Ok(self.following(id)) }
    fn merge_neighbours(&mut self, orb: &mut ExperienceOrbState) -> Result<()> {
        let others = &*self.others;
        let candidates = self.services.items.query_experience_orbs(orb.bounds.inflate(Vec3::new(0.5,0.5,0.5)), |h| {
            Ok(others.get(&h.id).filter(|o|o.handle==Some(h)&&o.state.can_merge_with(orb.entity_id,orb.value)).map(|o|o.state.bounds))
        })?;
        for handle in candidates {
            if let Some(mut other) = self.others.remove(&handle.id) {
                orb.merge_from(&mut other.state);
                self.services.items.remove_experience_orb(handle)?;
                emit(self.services.hooks.events, other.seen.into_iter().collect(), vec![experience::remove_packet(&[handle.id])]);
            }
        }
        Ok(())
    }
    fn move_orb(&mut self, orb: &mut ExperienceOrbState, random: &mut LegacyRandomSource, movement: Vec3) -> Result<()> {
        let mut provider = self.provider(&orb.physical, random)?.with_experience_orb_health(&mut orb.health)?;
        entity_move::move_entity(&mut orb.physical, MoverType::SelfMove, movement,
            EntityMoveContext { step_height:0.,descending:false,is_falling_block:false,
                can_walk_on_powder_snow:false,movement_emission:MovementEmission::None }, &mut provider)?;
        Ok(())
    }
    fn ground_friction(&mut self, orb: &ExperienceOrbState, random: &mut LegacyRandomSource) -> Result<f32> {
        let mut provider = self.provider(&orb.physical, random)?;
        let p = entity_move::on_position(&orb.physical,0.999999f32,&mut provider)?;
        mc121_rust::player_body::friction(provider.world.block(p.0,p.1,p.2)?)
    }
}

impl MainExperienceRuntime {
    pub(super) fn tick_one(
        &mut self, handle: EntityHandle, world: &mut WorldBackend, items: &mut RuntimeEntities,
        hooks: MainPressurePlateEntities<'_>,
    ) -> Result<()> {
        if items.entity_kind(handle) != Some(EntityKind::ExperienceOrb) { return Ok(()); }
        ensure!(self.orbs.get(&handle.id).is_some_and(|o|o.handle==Some(handle)), "registered XP owner/generation missing");
        let facts = hooks.context.item_facts(hooks.now, hooks.border, false)?;
        let events = hooks.events;
        let mut orb = self.orbs.remove(&handle.id).context("registered XP owner disappeared")?;
        if orb.state.removed { items.remove_experience_orb(handle)?; return Ok(()); }
        let result = {
            let services = OrbServices { items, hooks, handle };
            let mut host = OrbWorld { world, services, others:&mut self.orbs, facts };
            experience::tick(&mut orb.state,&mut orb.random,&mut host)
        };
        if orb.state.removed {
            items.remove_experience_orb(handle)?;
            emit(events,orb.seen.into_iter().collect(),vec![experience::remove_packet(&[handle.id])]);
        } else { self.orbs.insert(handle.id,orb); }
        self.revision = self.revision.wrapping_add(1);
        result
    }
    pub(super) fn last_level_up_tick(&self,id:i32)->i32{self.last_level_up.get(&id).copied().unwrap_or(0)}
    pub(super) fn require_level_up_sound_owner(&self,id:i32,levels:&[i32],physical:&EntityPhysicalState,items:&RuntimeEntities)->Result<()>{
        let last=self.last_level_up_tick(id);if levels.iter().any(|level|level%5==0&&(last as f32)<(physical.tick_count as f32-100.)){
            ensure!(items.sound_random_state48().is_some(),"level sound random owner unavailable");
        }Ok(())
    }
    /// Only positive giveExperienceLevels transitions enter this shared path.
    pub(super) fn level_up_sounds(&mut self,id:i32,levels:&[i32],physical:&EntityPhysicalState,items:&mut RuntimeEntities,registry:&EntityRegistry,events:&broadcast::Sender<PlayerEvent>)->Result<()>{
        for &level in levels {
            let last=self.last_level_up.get(&id).copied().unwrap_or(0);
            if level%5==0 && (last as f32)<(physical.tick_count as f32-100.) {
                let volume=if level>30 {1.} else {level as f32/30.}*0.75f32;
                let seed=items.next_sound_seed()?;
                let p=physical.position_vec();let mut w=Writer::new();
                w.varint(1114+1).varint(7).i32((p.x*8.)as i32).i32((p.y*8.)as i32).i32((p.z*8.)as i32).f32(volume).f32(1.).i64(seed);
                let recipients=registry.snapshot().iter().filter(|q|Vec3::new(q.position.x,q.position.y,q.position.z).subtract(p).length_squared()<256.).map(|q|q.entity_id).collect();
                emit(events,recipients,vec![Packet{id:0x68,payload:w.into_inner()}]);
                self.last_level_up.insert(id,physical.tick_count);
            }
        }
        Ok(())
    }
    pub(super) fn pickup_one(
        &mut self, handle:EntityHandle, id:i32, physical:&EntityPhysicalState,
        items:&mut RuntimeEntities, registry:&mut EntityRegistry,
        lifecycles:&mut BTreeMap<[u8;16],PlayerLifecycle>, containers:&BTreeMap<i32,SharedContainer>,
        random:&mut LegacyRandomSource,events:&broadcast::Sender<PlayerEvent>,
    )->Result<()> {
        if self.pickup_delay.get(&id).copied().unwrap_or(0)!=0 { return Ok(()); }
        let Some(orb)=self.orbs.get(&handle.id).filter(|o|o.handle==Some(handle)&&!o.state.removed) else { return Ok(()); };
        if !physical.bounds.inflate(Vec3::new(1.,0.5,1.)).intersects(&orb.state.bounds) { return Ok(()); }
        let player=registry.get(id).context("XP player missing")?;
        if player.gamemode==3 || !matches!(player.entity_data.get(9),Some(MetadataValue::Float(h))if *h>0.) {return Ok(());}
        let uuid=player.profile.uuid;
        let score=match player.entity_data.get(16){Some(MetadataValue::Int(v))=>*v,_=>bail!("XP score owner missing")};
        let amount=orb.state.value;
        let audience=orb.seen.iter().copied().collect::<Vec<_>>();
        let lifecycle=lifecycles.get_mut(&uuid).context("XP lifecycle missing")?;
        let rest=containers.get(&id).context("XP player container missing")?
            .transact(|menu|Ok((menu.repair_with_experience(amount,random)?,vec![])))?;
        let mut xp=lifecycle.experience.clone();let mut levels=Vec::new();let mut previous=xp.level;
        if rest>0 {experience::give_experience_points(&mut xp,rest,|level|{if level>previous||(previous==i32::MAX&&level==0){levels.push(level);}previous=level;Ok(())})?;}
        self.pickup_delay.insert(id,2);
        emit(events,audience,vec![experience::take_packet(handle.id,id)]);
        registry.set_entity_data(id,16,MetadataValue::Int(score.wrapping_add(rest.max(0))),false)?;
        lifecycle.experience=xp;
        self.level_up_sounds(id,&levels,physical,items,registry,events)?;
        // The embedding Player.doTick sends SetExperience from finish_player_tick.
        let orb=self.orbs.get_mut(&handle.id).context("XP pickup owner disappeared")?;
        orb.state.count=orb.state.count.wrapping_sub(1);
        if orb.state.count==0 {self.remove(handle.id,items,events)?;}
        self.revision=self.revision.wrapping_add(1);
        Ok(())
    }
}

impl LivePlayers {
    pub(super) fn finish_native_experience_player_tick(&mut self,id:i32,events:&broadcast::Sender<PlayerEvent>)->Result<()> {
        let player=self.registry.get(id).context("XP player missing")?;
        let xp=&self.player_lifecycle.get(&player.profile.uuid).context("XP player lifecycle missing")?.experience;
        if self.experience_runtime.last_sent_experience.get(&id).copied().unwrap_or(-1)!=xp.total {
            self.experience_runtime.last_sent_experience.insert(id,xp.total);
            emit(events,vec![id],vec![experience::experience_packet(xp)]);
        }
        Ok(())
    }
    pub(super) fn begin_native_experience_player_tick(&mut self,id:i32) {
        self.experience_runtime.begin_player_tick(id);
    }
    pub(super) fn pickup_one_native_experience(&mut self,handle:EntityHandle,id:i32,physical:&EntityPhysicalState,
        events:&broadcast::Sender<PlayerEvent>)->Result<()> {
        self.gameplay.require_supported_floor()?;
        self.experience_runtime.pickup_one(handle,id,physical,&mut self.item_runtime,&mut self.registry,
            &mut self.player_lifecycle,&self.containers,
            self.player_random.get_mut(&id).context("XP player random missing")?,events)
    }
    /// `Player.aiStep` touches one random orb of those in reach. The draw is
    /// also made for a single orb and while the pickup delay runs.
    pub(super) fn touch_one_experience_orb(&mut self,orbs:&[EntityHandle],id:i32,physical:&EntityPhysicalState,
        events:&broadcast::Sender<PlayerEvent>)->Result<()> {
        if orbs.is_empty() {return Ok(());}
        let random=self.player_random.get_mut(&id).context("XP player random missing")?;
        let chosen=random.next_bounded_i32(i32::try_from(orbs.len())?)? as usize;
        self.pickup_one_native_experience(orbs[chosen],id,physical,events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::{entity::PlayerProfile, world_rules::WorldRules};

    const AT: Position = Position { x: 0.5, y: 64., z: 0.5, yaw: 0., pitch: 0., on_ground: true };
    fn player(id: i32, name: &str, x: f64) -> PlayerState {
        PlayerState::new(id, PlayerProfile::offline(name).unwrap(), Position { x, ..AT }).unwrap()
    }

    #[tokio::test]
    async fn a_player_touches_one_random_orb_a_tick() -> Result<()> {
        let capture = fixtures(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/configuration.json")).await?;
        let (events, _receiver) = broadcast::channel(16);
        let mut players = LivePlayers::new(LegacyRandomSource::new(1), LegacyRandomSource::new(2),
            WorldContext::new(capture.dimension_facts, WorldRules::default(), WeatherState::default()), 2, true, events.clone());
        let mut player = player(42, "Collector", 0.5);
        player.gamemode = 0;
        let lifecycle = PlayerLifecycle::new("minecraft:overworld", 0)?;
        players.player_motion_runtime.register_native(&player, &lifecycle, &Default::default(), Vec3::ZERO, [0.1, 0.2, 0.3])?;
        let physical = players.player_motion_runtime.physical(42).unwrap().clone();
        let uuid = player.profile.uuid;
        players.player_lifecycle.insert(uuid, lifecycle);
        players.registry.register(player)?;
        players.containers.insert(42, SharedContainer::new().0);
        players.player_random.insert(42, LegacyRandomSource::new(9));
        let mut random = LegacyRandomSource::new(3);
        let saved = [(50, 1), (51, 2), (52, 4)].map(|(id, value)| {
            let state = ExperienceOrbState::new(id, Vec3::new(0.5, 64., 0.5), value, &mut random).unwrap();
            SavedExperienceOrb { state, random_state48: 5 }
        });
        players.experience_runtime = MainExperienceRuntime::restore(saved.to_vec(), &mut players.item_runtime)?;
        let orbs = players.experience_runtime.orbs.values().map(|orb| orb.handle.unwrap()).collect::<Vec<_>>();
        let mut expected = LegacyRandomSource::new(9);

        let chosen = expected.next_bounded_i32(3)? as usize;
        players.touch_one_experience_orb(&orbs, 42, &physical, &events)?;
        assert_eq!(players.player_lifecycle[&uuid].experience.total, [1, 2, 4][chosen]);
        assert!(players.experience_runtime.bounds(orbs[chosen]).is_none());
        assert_eq!(players.experience_runtime.count(), 2);

        // During the pickup delay the draw is made, but no orb is taken.
        let left = orbs.iter().copied().filter(|orb| *orb != orbs[chosen]).collect::<Vec<_>>();
        expected.next_bounded_i32(2)?;
        players.touch_one_experience_orb(&left, 42, &physical, &events)?;
        expected.next_bounded_i32(1)?;
        players.touch_one_experience_orb(&left[..1], 42, &physical, &events)?;
        players.touch_one_experience_orb(&[], 42, &physical, &events)?;
        assert_eq!(players.experience_runtime.count(), 2);
        assert_eq!(players.player_random[&42].state48(), expected.state48());
        Ok(())
    }
    #[test]
    fn a_new_life_has_no_pickup_delay_and_plays_level_up_sounds_again() {
        let mut runtime = MainExperienceRuntime::default();
        for (id, tick) in [(1, 5_000), (2, 6_000)] {
            runtime.initialize_player_cache(id);
            runtime.pickup_delay.insert(id, 2);
            runtime.last_level_up.insert(id, tick);
        }
        runtime.start_new_life(1);
        assert_eq!((runtime.pickup_delay.get(&1), runtime.last_level_up_tick(1), runtime.last_sent_experience[&1]), (None, 0, -1));
        assert_eq!((runtime.pickup_delay[&2], runtime.last_level_up_tick(2)), (2, 6_000));
    }
    #[test]
    fn a_dead_player_still_is_the_nearest_until_the_body_vanishes() -> Result<()> {
        let mut registry = EntityRegistry::default();
        let mut dead = player(1, "Dead", 1.);
        dead.entity_data.set(9, MetadataValue::Float(0.), false)?;
        let mut spectator = player(2, "Spectator", 0.);
        spectator.gamemode = 3;
        for player in [dead.clone(), spectator, player(3, "Alive", 4.)] { registry.register(player)?; }
        let nearest = |registry: &EntityRegistry, radius| nearest_player(registry, Vec3::new(0., 64., 0.5), radius);
        let target = nearest(&registry, 8.).unwrap();
        assert!(target.entity_id == 1 && target.dead);
        dead.removed = true;
        registry.replace(dead)?;
        assert_eq!(nearest(&registry, 8.).unwrap().entity_id, 3);
        assert!(nearest(&registry, 4.).is_none());
        Ok(())
    }
}
