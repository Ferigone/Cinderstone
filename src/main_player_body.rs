//! Real native Player body composition; the connection listener owns its clock.
use super::main_player_motion_hooks as motion_host;
use super::*;
use mc121_rust::item_host::RuntimeGameplayHooks;
use mc121_rust::{
    combat::attributes::PlayerAttribute,
    effects::mob_effects::WATER_BREATHING,
    entity_base::BaseEffect,
    entity_move::{self, EntityMoveWorld, ProfileEvent},
    entity_state::EntityPhysicalState,
    main_player_motion::{
        FallParticles, PlayerBodyTickHooks, PlayerMotion, PlayerMotionFrame, PlayerMotionHooks,
        PlayerMoveHooks, PlayerTeleportRequest,
    },
    player_body::{self, PlayerBodyHooks, PlayerBodyPhase, PlayerBodyState},
    player_body_world::PlayerBodyWorldHooks,
    player_effects::{self, Effect},
    player_movement::{MovementEnvironment, TeleportCommand},
    player_stats::StatKey,
};

pub(super) fn player_sound(
    registry: &EntityRegistry,
    runtime: &mut RuntimeEntities,
    events: &broadcast::Sender<PlayerEvent>,
    s: &EntityPhysicalState,
    key: &str,
    volume: f32,
    pitch: f32,
) -> Result<()> {
    let id = player_body::sound_id(key)?;
    let seed = runtime.next_sound_seed()?;
    let p = s.position_vec();
    let mut w = Writer::new();
    w.varint(id + 1)
        .varint(7)
        .i32((p.x * 8.) as i32)
        .i32((p.y * 8.) as i32)
        .i32((p.z * 8.) as i32)
        .f32(volume)
        .f32(pitch)
        .i64(seed);
    let radius = f64::from(if volume > 1. { volume * 16. } else { 16. });
    let recipients = registry
        .snapshot()
        .into_iter()
        .filter(|q| q.entity_id != s.entity_id)
        .filter(|q| {
            Vec3::new(q.position.x, q.position.y, q.position.z)
                .subtract(p)
                .length_squared()
                < radius * radius
        })
        .map(|q| q.entity_id)
        .collect::<Vec<_>>();
    if !recipients.is_empty() {
        let _ = events.send(PlayerEvent::WorldAudience {
            recipients: Arc::new(recipients),
            packets: Arc::new(vec![Packet {
                id: 0x68,
                payload: w.into_inner(),
            }]),
        });
    }
    Ok(())
}
pub(super) struct BodyHooks<'a> {
    id: i32,
    uuid: [u8; 16],
    players: &'a mut LivePlayers,
    events: &'a broadcast::Sender<PlayerEvent>,
    region: Option<main_chunk_runtime::CurrentChunkQueryRegion>,
    frame: PlayerMotionFrame,
    border: CollisionBorder,
    colliders: &'a [CollisionEntity],
    step: &'a mut motion_host::effects::PlayerStepState,
    starting_to_fall: &'a mut Option<Vec3>,
    body: Option<&'a mut PlayerBodyState>,
    entity_counter: Option<&'a AtomicI32>,
    pub(super) chunk_source_requested: bool,
}
impl<'a> BodyHooks<'a> {
    pub(super) fn for_packet(
        players: &'a mut LivePlayers,
        events: &'a broadcast::Sender<PlayerEvent>,
        id: i32,
        uuid: [u8; 16],
        region: Option<main_chunk_runtime::CurrentChunkQueryRegion>,
        frame: PlayerMotionFrame,
        border: CollisionBorder,
        colliders: &'a [CollisionEntity],
        step: &'a mut motion_host::effects::PlayerStepState,
        starting_to_fall: &'a mut Option<Vec3>,
    ) -> Self {
        Self {
            id,
            uuid,
            players,
            events,
            region,
            frame,
            border,
            colliders,
            step,
            starting_to_fall,
            body: None,
            entity_counter: None,
            chunk_source_requested: false,
        }
    }

    fn motion<T>(
        &mut self,
        f: impl FnOnce(&mut motion_host::MainMotionHooks<'_>) -> Result<T>,
    ) -> Result<T> {
        let LivePlayers {
            registry,
            gameplay,
            chunk_runtime,
            item_runtime,
            player_random,
            player_lifecycle,
            world_interactions,
            player_combat,
            player_effects,
            ..
        } = &mut *self.players;
        f(&mut motion_host::MainMotionHooks {
            effects: player_effects.get(&self.id).context("body effect owner absent")?,
            id: self.id,
            uuid: self.uuid,
            registry,
            gameplay,
            lifecycle: player_lifecycle
                .get_mut(&self.uuid)
                .context("native body lifecycle missing")?,
            manager: &chunk_runtime.manager,
            region: self.region,
            fluid_shapes: &mut world_interactions.fluid_shapes,
            runtime: item_runtime,
            entity_random: player_random
                .get_mut(&self.id)
                .context("native body RNG missing")?,
            events: self.events,
            step: self.step,
            starting_to_fall: self.starting_to_fall,
            chunk_source_requested: false,
            hits: &mut player_combat.hits,
        })
    }
    /// Apply what `MainMotionHooks` or the food phase has queued. None of these
    /// sources knocks its victim back.
    fn apply_hits(&mut self, state: &EntityPhysicalState) {
        for hit in std::mem::take(&mut self.players.player_combat.hits) {
            self.players.hurt_player(hit.victim, hit.source, hit.amount, state, self.events);
        }
    }
    /// One step of the effects or the equipment, and what it does to the body.
    fn effects(&mut self, m: &mut PlayerMotion, step: impl FnOnce(&mut main_player_effects::EffectHost<'_>) -> Result<()>) -> Result<()> {
        let (_, outcome) = self.players.with_effects(self.id, &m.physical, self.events, step);
        outcome.apply(&mut m.physical);
        self.refresh_motion(m)
    }
    fn refresh_motion(&mut self, m: &mut PlayerMotion) -> Result<()> {
        let effects = self.players.player_effects.get(&self.id).context("body effect owner absent")?;
        main_player_effects::apply_effects(m, effects);
        Ok(())
    }
    /// `Player.turtleHelmetTick`.
    fn turtle_helmet_tick(&mut self, m: &mut PlayerMotion) -> Result<()> {
        let equipment = self.players.player_equipment(self.id)?;
        let helmet = equipment.get(mc121_rust::equipment::EquipmentSlot::Head);
        let worn = !helmet.is_empty() && inventory::item_name(helmet.item_id) == Some("turtle_helmet");
        if !worn || m.physical.fluid_on_eyes & mc121_rust::entity_base::FluidTag::Water.mask() != 0 {
            return Ok(());
        }
        let breathing = Effect::with_flags(WATER_BREATHING, 200, 0, false, false, true);
        self.effects(m, |host| player_effects::add_effect(host, breathing).map(drop))
    }
    fn food(&mut self, phase: PlayerBodyPhase, m: &PlayerMotion) -> Result<()> {
        let facts = main_player_food::MainFoodFacts {
            difficulty: self.players.native_difficulty,
            natural_regeneration: self
                .players
                .world_context
                .rules
                .boolean("naturalRegeneration")
                .context("native body naturalRegeneration rule missing")?,
            tick_count: m.physical.tick_count,
            max_health: self.players.attribute(self.id, PlayerAttribute::MaxHealth)? as f32,
        };
        let LivePlayers {
            registry,
            gameplay,
            player_lifecycle,
            player_food_runtime,
            player_combat,
            ..
        } = &mut *self.players;
        let lifecycle = player_lifecycle
            .get_mut(&self.uuid)
            .context("native body lifecycle missing")?;
        match phase {
            PlayerBodyPhase::PeacefulFood => player_food_runtime.peaceful_ai_step(
                self.id,
                lifecycle,
                facts,
                main_player_food::MainFoodServices {
                    registry,
                    gameplay,
                    events: self.events,
                    hits: &mut player_combat.hits,
                },
            ),
            _ => {
                player_food_runtime.player_tick_food_and_stats(
                    self.id,
                    lifecycle,
                    facts,
                    main_player_food::MainFoodServices {
                        registry,
                        gameplay,
                        events: self.events,
                        hits: &mut player_combat.hits,
                    },
                )?;
                // Starvation comes before the health packet of this tick.
                self.apply_hits(&m.physical);
                let LivePlayers { registry, gameplay, player_lifecycle, player_food_runtime, player_combat, .. } = &mut *self.players;
                player_food_runtime.send_health_changes(
                    self.id,
                    player_lifecycle.get_mut(&self.uuid).context("native body lifecycle missing")?,
                    facts,
                    main_player_food::MainFoodServices { registry, gameplay, events: self.events, hits: &mut player_combat.hits },
                )?;
                Ok(())
            }
        }
    }
    fn push_players(&mut self, m: &mut PlayerMotion) -> Result<()> {
        let registry = &self.players.registry;
        let handles =
            self.players
                .item_runtime
                .native_body_query(m.physical.bounds, self.id, |h| {
                    let Some(p) = registry.get(h.id) else {
                        return Ok(None);
                    };
                    let alive = matches!(p.entity_data.get(9), Some(MetadataValue::Float(health)) if *health > 0.);
                    if p.gamemode == 3 || !alive {
                        return Ok(None);
                    }
                    let d = player_physics::player_dimensions(p.metadata.pose, 1.)?;
                    Ok(Some(Aabb::player(
                        Vec3::new(p.position.x, p.position.y, p.position.z),
                        d.width,
                        d.height,
                    )))
                })?;
        // Native profiles have no teams, vehicles, passengers or non-player pushable
        // bodies. Exact section order above is retained, including the cramming RNG.
        let limit = self
            .players
            .world_context
            .rules
            .integer("maxEntityCramming")
            .context("maxEntityCramming rule missing")?;
        if limit > 0
            && handles.len() > (limit - 1) as usize
            && self
                .players
                .player_random
                .get_mut(&self.id)
                .context("body RNG missing")?
                .next_bounded_i32(4)?
                == 0
        {
            self.body_hurt(&m.physical, "cramming", 6.)?;
        }
        for h in handles {
            let Some(other) = self.players.player_motion_runtime.players.get_mut(&h.id) else {
                bail!("pushable player lacks native physical owner")
            };
            if other.motion.physical.no_physics || m.physical.no_physics {
                continue;
            }
            let mut dx = m.physical.position.x - other.motion.physical.position.x;
            let mut dz = m.physical.position.z - other.motion.physical.position.z;
            let length = dx.abs().max(dz.abs());
            if length < 0.009999999776482582 {
                continue;
            }
            let root = length.sqrt();
            dx /= root;
            dz /= root;
            let factor = (1. / root).min(1.);
            dx *= factor;
            dz *= factor;
            dx *= 0.05000000074505806;
            dz *= 0.05000000074505806;
            other.motion.physical.velocity.x -= dx;
            other.motion.physical.velocity.z -= dz;
            other.motion.physical.has_impulse = true;
            m.physical.velocity.x += dx;
            m.physical.velocity.z += dz;
            m.physical.has_impulse = true;
            if let Some(life) = self
                .players
                .player_lifecycle
                .get_mut(&other.motion.physical.uuid)
            {
                life.motion_velocity = Some(other.motion.physical.velocity);
            }
        }
        Ok(())
    }
}
impl PlayerMoveHooks for BodyHooks<'_> {
    fn owns_player_body(&self) -> bool {
        true
    }
    fn fluid_ray_shape(
        &mut self,
        w: &mut WorldBackend,
        p: entity_move::BlockPos,
        f: mc121_rust::fluid_physics::FluidState,
    ) -> Result<geometry::VoxelShape> {
        self.motion(|h| h.fluid_ray_shape(w, p, f))
    }
    fn block_entity_inside(
        &mut self,
        w: &mut WorldBackend,
        s: &mut EntityPhysicalState,
        p: entity_move::BlockPos,
        b: u32,
    ) -> Result<()> {
        if self.players.redstone_entity_inside_with_body(
            w,
            p,
            s,
            self.frame.game_time,
            self.border,
            self.events,
        )? {
            return Ok(());
        }
        self.motion(|h| h.block_entity_inside(w, s, p, b))?;
        self.apply_hits(s);
        Ok(())
    }
    fn fire_extinguished(&mut self, s: &EntityPhysicalState) -> Result<()> {
        self.motion(|h| h.fire_extinguished(s))
    }
    fn in_rain(&mut self, w: &mut WorldBackend, s: &EntityPhysicalState) -> Result<bool> {
        use mc121_rust::rain_physics::RainExposure;
        let (lighting, manager) = self.players.chunk_runtime.native_lighting_parts()?;
        let owner = self
            .players
            .rain_context
            .as_mut()
            .context("player rain exposure owner missing")?;
        mc121_rust::native_rain::NativeFlatPlainsRainFrame::new(owner, lighting, manager)
            .is_in_rain(w, s)
    }
    fn swim_emission(&mut self, s: &EntityPhysicalState) -> Result<()> {
        self.motion(|h| h.swim_emission(s))
    }
    fn position_changed(&mut self, s: &EntityPhysicalState) -> Result<()> {
        self.motion(|h| h.position_changed(s))
    }
    fn fall_distance_reset(&mut self, s: &EntityPhysicalState) -> Result<()> {
        self.motion(|h| h.fall_distance_reset(s))
    }
    fn profile(&mut self, e: ProfileEvent) {
        self.players
            .gameplay
            .frame(
                &self.players.registry,
                &self.players.chunk_runtime.manager,
                true,
            )
            .profile(e)
    }
    fn walking_step_sound(
        &mut self,
        w: &mut WorldBackend,
        s: &EntityPhysicalState,
        p: entity_move::BlockPos,
        b: u32,
    ) -> Result<()> {
        self.motion(|h| h.walking_step_sound(w, s, p, b))
    }
    fn step_game_event(&mut self, s: &EntityPhysicalState, b: u32) -> Result<()> {
        self.motion(|h| h.step_game_event(s, b))
    }
    fn inside_block(&mut self, s: &EntityPhysicalState, b: u32) -> Result<()> {
        self.motion(|h| h.inside_block(s, b))
    }
}
impl PlayerMotionHooks for BodyHooks<'_> {
    fn send_teleport(&mut self, c: TeleportCommand) -> Result<()> {
        self.motion(|h| h.send_teleport(c))
    }
    fn acknowledge_block_changes(&mut self, n: i32) -> Result<()> {
        self.motion(|h| h.acknowledge_block_changes(n))
    }
    fn move_chunk_source(&mut self, s: &EntityPhysicalState) -> Result<()> {
        self.motion(|h| h.move_chunk_source(s))?;
        self.chunk_source_requested = true;
        Ok(())
    }
    fn award_stat(&mut self, id: i32, k: StatKey, n: i32) -> Result<()> {
        self.motion(|h| h.award_stat(id, k, n))
    }
    fn food_exhaustion(&mut self, s: &EntityPhysicalState, amount: f32) -> Result<()> {
        self.motion(|h| h.food_exhaustion(s, amount))
    }
    fn fall_on(&mut self, s: &EntityPhysicalState, fall_distance: f32) -> Result<()> {
        self.motion(|h| h.fall_on(s, fall_distance))
    }
    fn hit_ground(&mut self, s: &EntityPhysicalState, b: u32) -> Result<()> {
        self.motion(|h| h.hit_ground(s, b))?;
        self.apply_hits(s);
        Ok(())
    }
    fn on_changed_block(
        &mut self,
        w: &mut WorldBackend,
        s: &EntityPhysicalState,
        p: entity_move::BlockPos,
    ) -> Result<()> {
        self.motion(|h| h.on_changed_block(w, s, p))?;
        self.players.run_location_effects(self.id, w, s, self.events);
        Ok(())
    }
    fn fall_particles(&mut self, s: &EntityPhysicalState, p: FallParticles) -> Result<()> {
        self.motion(|h| h.fall_particles(s, p))
    }
}
impl PlayerBodyWorldHooks for BodyHooks<'_> {
    fn body_minimum_build_height(&self) -> i32 {
        self.players.world_context.dimension.min_y
    }
    fn body_ultrawarm(&self) -> bool {
        self.players.world_context.dimension.ultrawarm
    }
    fn body_next_float(&mut self) -> Result<f32> {
        Ok(self
            .players
            .player_random
            .get_mut(&self.id)
            .context("body entity RNG absent")?
            .next_f32())
    }
    fn body_next_double(&mut self) -> Result<f64> {
        Ok(self
            .players
            .player_random
            .get_mut(&self.id)
            .context("body entity RNG absent")?
            .next_f64())
    }
    fn body_sound(&mut self, s: &EntityPhysicalState, key: &str, v: f32, p: f32) -> Result<()> {
        player_sound(
            &self.players.registry,
            &mut self.players.item_runtime,
            self.events,
            s,
            key,
            v,
            p,
        )
    }
    fn body_sprint_particle(
        &mut self,
        w: &mut WorldBackend,
        s: &EntityPhysicalState,
    ) -> Result<()> {
        let p = if let Some(support) = s.supporting_block {
            let f = *entity_move::block_facts(w.block(support.0, support.1, support.2)?)?;
            if f.fence() || f.wall() || f.fence_gate() {
                support
            } else {
                (
                    support.0,
                    (s.position.y - f64::from(0.2f32)).floor() as i32,
                    support.2,
                )
            }
        } else {
            (
                s.block_position.0,
                (s.position.y - f64::from(0.2f32)).floor() as i32,
                s.block_position.2,
            )
        };
        let b = w.block(p.0, p.1, p.2)?;
        if player_body::sprint_render_visible(b)? {
            self.body_next_double()?;
            self.body_next_double()?;
        }
        Ok(())
    }
    fn body_base_effect(&mut self, s: &EntityPhysicalState, e: BaseEffect) -> Result<()> {
        match e {
            BaseEffect::MeltFrozen {
                position,
                event,
                data,
            } => {
                let mut w = Writer::new();
                w.i32(event)
                    .i64(pack_position(position.0, position.1, position.2))
                    .i32(data)
                    .bool(false);
                let recipients = self
                    .players
                    .registry
                    .snapshot()
                    .into_iter()
                    .filter(|p| {
                        Vec3::new(p.position.x, p.position.y, p.position.z)
                            .subtract(s.position_vec())
                            .length_squared()
                            < 4096.
                    })
                    .map(|p| p.entity_id)
                    .collect::<Vec<_>>();
                let _ = self.events.send(PlayerEvent::WorldAudience {
                    recipients: Arc::new(recipients),
                    packets: Arc::new(vec![Packet {
                        id: 0x28,
                        payload: w.into_inner(),
                    }]),
                });
                Ok(())
            }
            // Player.playSound leaves the sound to the client of the player.
            BaseEffect::LavaBurnSound { volume, pitch } =>
                self.players.play_player_sound_at(Some(self.id), s.position_vec(), "generic.burn", (volume, pitch), self.events),
            BaseEffect::StopRiding { .. } | BaseEffect::DiscardBelowWorld => bail!("unported Player base effect {e:?}"),
        }
    }
    fn body_movement_speed(&self) -> Result<f32> {
        Ok(self.players.attribute(self.id, PlayerAttribute::MovementSpeed)? as f32)
    }
    fn body_hurt(
        &mut self,
        state: &EntityPhysicalState,
        source: &'static str,
        amount: f32,
    ) -> Result<bool> {
        let source = main_player_damage::DamageSource::new(source)?;
        Ok(self.players.hurt_player(self.id, source, amount, state, self.events).hurt)
    }
    fn body_burning_time(&self) -> Result<f64> {
        self.players.attribute(self.id, PlayerAttribute::BurningTime)
    }
    fn body_oxygen_bonus(&self) -> Result<f64> {
        self.players.attribute(self.id, PlayerAttribute::OxygenBonus)
    }
    fn body_flying_speed(&self, sprinting: bool, flying: bool) -> Result<f32> {
        let life = self
            .players
            .player_lifecycle
            .get(&self.uuid)
            .context("body abilities absent")?;
        Ok(if flying {
            life.abilities.flying_speed * if sprinting { 2. } else { 1. }
        } else if sprinting {
            0.025999999
        } else {
            0.02
        })
    }
}
impl PlayerBodyHooks for BodyHooks<'_> {
    fn phase(
        &mut self,
        p: PlayerBodyPhase,
        m: &mut PlayerMotion,
        w: &mut WorldBackend,
        body: &mut PlayerBodyState,
    ) -> Result<()> {
        match p {
            PlayerBodyPhase::EnchantmentTick => {
                self.players.tick_location_effects(self.id, w, m, self.events);
                Ok(())
            }
            PlayerBodyPhase::BlockPosition => {
                self.players.enter_block(self.id, w, &m.physical, self.events);
                self.refresh_motion(m)
            }
            PlayerBodyPhase::WallAndBorder => {
                if main_player_environment::in_wall(w, &m.physical)? {
                    self.body_hurt(&m.physical, "in_wall", 1.)?;
                } else if let Some(amount) = main_player_environment::border_damage(self.border, self.players.border_damage, m.physical.position_vec()) {
                    self.body_hurt(&m.physical, "outside_border", amount)?;
                }
                Ok(())
            }
            PlayerBodyPhase::Effects => self.effects(m, |host| player_effects::tick_effects(host)),
            PlayerBodyPhase::Equipment => {
                self.players.update_equipment(self.id, w, &m.physical, self.events);
                self.refresh_motion(m)
            }
            PlayerBodyPhase::ItemUse => {
                let outcome = self.players.tick_item_use_body(
                self.id,
                &m.physical,
                self.region.context("body use requires loaded region")?,
                self.events,
                main_item_use::UseDropOwners {
                    world: w,
                    entity_counter: self.entity_counter.context("body use requires the entity ID owner")?,
                    game_time: self.frame.game_time,
                    border: self.border,
                },
                )?;
                outcome.apply(&mut m.physical);
                self.refresh_motion(m)
            }
            PlayerBodyPhase::PeacefulFood => self.food(p, m),
            PlayerBodyPhase::FoodAndHealth => {
                // LivingEntity.tick ends with refreshDirtyAttributes.
                self.effects(m, |host| player_effects::refresh_dirty_attributes(host))?;
                self.food(p, m)
            }
            PlayerBodyPhase::InventoryTick => self
                .players
                .containers
                .get(&self.id)
                .context("body inventory absent")?
                .read(|menu| -> Result<()> {
                    for stack in &menu.inventory.slots()[5..] {
                        if !stack.is_empty() {
                            ensure!(
                                player_body::inventory_tick_is_default(stack.item_id),
                                "special Item.inventoryTick requires actual implementation"
                            );
                        }
                    }
                    Ok(())
                })?,
            PlayerBodyPhase::PushEntities => self.push_players(m),
            PlayerBodyPhase::Pickup => {
                self.players.gameplay.connection_item_phase(self.id)?;
                let pickup = PickupPlayer {
                    entity_id: self.id, uuid: self.uuid, bounds: m.physical.bounds,
                    alive: !self.players.is_dead(self.id), spectator: false, vehicle_bounds: None,
                };
                let candidates = {
                    let LivePlayers { item_runtime, experience_runtime, .. } = &mut *self.players;
                    item_runtime.native_pickup_candidates(pickup, |handle| Ok(experience_runtime.bounds(handle)))?
                };
                let mut orbs = Vec::new();
                for handle in candidates {
                    match self.players.item_runtime.entity_kind(handle) {
                        Some(mc121_rust::runtime_entity_index::EntityKind::Item) => {
                            let active_native = self.players.native_containers.has_open(self.id);
                            let active_crafting = self.players.crafting_tables.has_open(self.id);
                            let active_furnace = self.players.furnaces.has_open(self.id);
                            let active_stonecutter = self.players.stonecutters.has_open(self.id);
                            let active_smithing = self.players.smithing_tables.has_open(self.id);
                            let active_loom = self.players.looms.has_open(self.id);
                            let active_grindstone = self.players.grindstones.has_open(self.id);
                            let active_anvil = self.players.anvils.has_open(self.id);
                            ensure!(
                                u8::from(active_native) + u8::from(active_crafting)
                                    + u8::from(active_furnace) + u8::from(active_stonecutter)
                                    + u8::from(active_smithing) + u8::from(active_loom)
                                    + u8::from(active_grindstone) + u8::from(active_anvil) <= 1,
                                "multiple current player menus during pickup"
                            );
                            let actor_id = self.id;
                            let LivePlayers { registry, gameplay, item_runtime, containers, chunk_runtime, native_containers, crafting_tables, furnaces, stonecutters, smithing_tables, looms, grindstones, anvils, .. } = &mut *self.players;
                            let mut frame = gameplay.frame_current(registry, &chunk_runtime.manager, true,
                                self.region.context("body pickup requires loaded region")?);
                            let mut host = RuntimeInventoryHost::new(registry, containers, &mut frame);
                            let mut native_sync = |hooks: &mut main_item_gameplay::MainGameplayFrame<'_>,
                                                   inventory: &mc121_rust::inventory::PlayerInventory,
                                                   candidate: Option<&ItemStack>| {
                                if let Some(candidate) = candidate {
                                    match native_containers.preflight_inventory_pickup(&*w, actor_id, pickup, inventory, candidate, hooks) {
                                        Ok(()) => Ok(ExternalMenuPickupResult::Admit),
                                        Err(error) if error.is::<main_workstation_components::UnsupportedFoodIdentity>() =>
                                            Ok(ExternalMenuPickupResult::Refuse),
                                        Err(error) => Err(error),
                                    }
                                } else {
                                    native_containers.broadcast_for_inventory(&*w, actor_id, pickup, inventory, hooks)
                                        .map(ExternalMenuPickupResult::Packets)
                                }
                            };
                            let mut crafting_sync = |hooks: &mut main_item_gameplay::MainGameplayFrame<'_>,
                                                     inventory: &mc121_rust::inventory::PlayerInventory,
                                                     candidate: Option<&ItemStack>| {
                                if let Some(candidate) = candidate {
                                    match crafting_tables.preflight_inventory_pickup(actor_id, pickup, inventory, candidate, hooks) {
                                        Ok(()) => Ok(ExternalMenuPickupResult::Admit),
                                        Err(error) if error.is::<main_workstation_components::UnsupportedFoodIdentity>() =>
                                            Ok(ExternalMenuPickupResult::Refuse),
                                        Err(error) => Err(error),
                                    }
                                } else {
                                    crafting_tables.broadcast_for_inventory(actor_id, pickup, inventory, hooks)
                                        .map(ExternalMenuPickupResult::Packets)
                                }
                            };
                            let mut furnace_sync = |inventory: &mc121_rust::inventory::PlayerInventory|
                                furnaces.broadcast_for_inventory(&*w, actor_id, inventory);
                            let mut stonecutter_sync = |hooks: &mut main_item_gameplay::MainGameplayFrame<'_>, inventory: &mc121_rust::inventory::PlayerInventory|
                                stonecutters.broadcast_for_inventory(actor_id, pickup, inventory, hooks);
                            let mut smithing_sync = |hooks: &mut main_item_gameplay::MainGameplayFrame<'_>, inventory: &mc121_rust::inventory::PlayerInventory|
                                smithing_tables.broadcast_for_inventory(actor_id, pickup, inventory, hooks);
                            let mut loom_sync = |hooks: &mut main_item_gameplay::MainGameplayFrame<'_>, inventory: &mc121_rust::inventory::PlayerInventory|
                                looms.broadcast_for_inventory(actor_id, pickup, inventory, hooks);
                            let mut grindstone_sync = |hooks: &mut main_item_gameplay::MainGameplayFrame<'_>, inventory: &mc121_rust::inventory::PlayerInventory|
                                grindstones.broadcast_for_inventory(actor_id, pickup, inventory, hooks);
                            let mut anvil_sync = |hooks: &mut main_item_gameplay::MainGameplayFrame<'_>,
                                                  inventory: &mc121_rust::inventory::PlayerInventory,
                                                  candidate: Option<&ItemStack>| {
                                if let Some(candidate) = candidate {
                                    match anvils.preflight_inventory_pickup(actor_id, pickup, inventory, candidate, hooks) {
                                        Ok(()) => Ok(ExternalMenuPickupResult::Admit),
                                        Err(error) if error.is::<main_anvil_context::UnsupportedAnvilEnchantmentContext>()
                                            || error.is::<main_workstation_components::UnsupportedFoodIdentity>() =>
                                            Ok(ExternalMenuPickupResult::Refuse),
                                        Err(error) => Err(error),
                                    }
                                } else {
                                    anvils.broadcast_for_inventory(actor_id, pickup, inventory, hooks)
                                        .map(ExternalMenuPickupResult::Packets)
                                }
                            };
                            if active_native {
                                host = host.with_external_menu_sync_and_pickup_preflight(pickup, &mut native_sync);
                            } else if active_crafting {
                                host = host.with_external_menu_sync_and_pickup_preflight(pickup, &mut crafting_sync);
                            } else if active_anvil {
                                host = host.with_external_menu_sync_and_pickup_preflight(pickup, &mut anvil_sync);
                            } else if active_grindstone {
                                host = host.with_external_menu_sync_and_hooks(pickup, &mut grindstone_sync);
                            } else if active_loom {
                                host = host.with_external_menu_sync_and_hooks(pickup, &mut loom_sync);
                            } else if active_smithing {
                                host = host.with_external_menu_sync_and_hooks(pickup, &mut smithing_sync);
                            } else if active_stonecutter {
                                host = host.with_external_menu_sync_and_hooks(pickup, &mut stonecutter_sync);
                            } else if active_furnace {
                                host = host.with_external_menu_sync(actor_id, &mut furnace_sync);
                            }
                            item_runtime.player_touch_item(handle, pickup, &mut host)?;
                        }
                        Some(mc121_rust::runtime_entity_index::EntityKind::ExperienceOrb) => {
                            orbs.push(handle);
                        }
                        _ => {}
                    }
                }
                self.players.touch_one_experience_orb(&orbs, self.id, &m.physical, self.events)?;
                Ok(())
            }
            PlayerBodyPhase::FinishPlayerTick => {
                let stack = self
                    .players
                    .containers
                    .get(&self.id)
                    .context("body inventory absent")?
                    .read(|menu| menu.inventory.selected_stack(0).cloned())??;
                if body.last_main_hand.count != stack.count
                    || !body.last_main_hand.same_item_same_components(&stack)?
                {
                    if body.last_main_hand.item_id != stack.item_id {
                        body.attack_strength_ticker = 0;
                    }
                    body.last_main_hand = stack;
                }
                self.turtle_helmet_tick(m)?;
                let mut collision = RuntimeCollision::new(
                    w,
                    CollisionActor {
                        entity_id: self.id,
                        position: m.physical.position_vec(),
                    },
                    self.colliders,
                    self.border,
                );
                let input = PlayerPoseInput {
                    shift_key_down: m.controls.shift,
                    flying: m.controls.flying,
                    spectator: false,
                    fall_flying: false,
                    swimming: m.physical.is_swimming(),
                    sleeping: false,
                    auto_spin_attack: false,
                    passenger: false,
                };
                let pose = player_physics::update_player_pose(
                    &mut collision,
                    self.id,
                    m.physical.position_vec(),
                    m.physical.pose,
                    input,
                    1.,
                    EntityCollisionContext {
                        bottom_y: m.physical.position.y,
                        descending: m.controls.shift,
                        fall_distance: m.physical.fall_distance,
                        is_falling_block: false,
                        can_walk_on_powder_snow: m.controls.can_walk_on_powder_snow,
                    },
                )?;
                m.set_pose(pose)?;
                Ok(())
            }
        }
    }
}
impl PlayerBodyTickHooks for BodyHooks<'_> {
    fn player_do_tick(&mut self, m: &mut PlayerMotion, w: &mut WorldBackend) -> Result<()> {
        let body = self.body.take().context("reentrant native Player.doTick")?;
        let colliders = self.colliders;
        let result = player_body::tick(body, m, w, colliders, self.border, self.frame, self);
        self.body = Some(body);
        result
    }
}

impl LivePlayers {
    pub(super) fn tick_native_player_body(
        &mut self,
        id: i32,
        world: &mut WorldBackend,
        game_time: i64,
        border: CollisionBorder,
        events: &broadcast::Sender<PlayerEvent>,
        entity_counter: &AtomicI32,
    ) -> Result<()> {
        let mut entry = self
            .player_motion_runtime
            .players
            .remove(&id)
            .context("native body motion owner missing")?;
        let result = (|| -> Result<()> {
            self.begin_native_experience_player_tick(id);
            let mut player = self
                .registry
                .get(id)
                .cloned()
                .context("native body player missing")?;
            if let Some(metadata) = self.pending_metadata.get(&id) {
                player.metadata = *metadata;
            }
            let lifecycle = self
                .player_lifecycle
                .get(&player.profile.uuid)
                .context("native body lifecycle missing")?;
            let effects = self.player_effects.get(&id).context("native body effect owner missing")?;
            motion_host::sync_presentation(&mut entry.motion, &player, lifecycle, effects)?;
            ensure!(
                matches!(player.entity_data.get(9),Some(MetadataValue::Float(v))if *v>0.),
                "dead Player body requires real death owner"
            );
            let b = entry
                .motion
                .physical
                .bounds
                .inflate(Vec3::new(17., 17., 17.));
            let min = (
                (b.min_x.floor() as i32).div_euclid(16),
                (b.min_z.floor() as i32).div_euclid(16),
            );
            let max = (
                (b.max_x.floor() as i32).div_euclid(16),
                (b.max_z.floor() as i32).div_euclid(16),
            );
            let region = self.chunk_runtime.certify_current_query_region(
                world,
                &mut self.chunk_transports,
                events,
                game_time,
                min,
                max,
            )?;
            let colliders = self
                .registry
                .snapshot()
                .into_iter()
                .map(|p| -> Result<_> {
                    let d = player_physics::player_dimensions(p.metadata.pose, 1.)?;
                    Ok(CollisionEntity {
                        entity_id: p.entity_id,
                        bounds: Aabb::player(
                            Vec3::new(p.position.x, p.position.y, p.position.z),
                            d.width,
                            d.height,
                        ),
                        spectator: p.gamemode == 3,
                        can_collide_with_actor: false,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let frame = PlayerMotionFrame {
                game_time,
                environment: MovementEnvironment {
                    runs_normally: true,
                    disable_elytra_movement_check: false,
                    singleplayer_owner: false,
                    flight_allowed: self.game_modes.allow_flight,
                },
                rain_known_absent: !self.world_context.weather().is_raining(),
                dead_or_dying: false,
            };
            let mut host = BodyHooks {
                id,
                uuid: player.profile.uuid,
                players: self,
                events,
                region: Some(region),
                frame,
                border,
                colliders: &colliders,
                step: &mut entry.step,
                starting_to_fall: &mut entry.starting_to_fall,
                body: Some(&mut entry.body),
                entity_counter: Some(entity_counter),
                chunk_source_requested: false,
            };
            let tick = entry
                .motion
                .listener_tick(world, &colliders, border, frame, &mut host)?;
            if let Some(reason) = tick.disconnect {
                if let Some(disconnect) = host.players.disconnects.get(&id) {
                    disconnect.send_replace(Some(reason));
                }
            }
            Ok(())
        })();
        let s = &entry.motion.physical;
        if let Some(lifecycle) = self.player_lifecycle.get_mut(&s.uuid) {
            lifecycle.motion_velocity = Some(s.velocity);
            lifecycle.fall_distance = s.fall_distance;
            lifecycle.remaining_fire_ticks = s.remaining_fire_ticks;
        }
        let sync_result = (|| -> Result<()> {
            if let Some(event) = self.registry.update_position(id, s.position)? {
                self.publish(event, events);
            }
            self.registry
                .set_entity_data(id, 0, MetadataValue::Byte(s.shared_flags), false)?;
            self.registry
                .set_entity_data(id, 1, MetadataValue::Int(s.air_supply), false)?;
            self.registry
                .set_entity_data(id, 7, MetadataValue::Int(s.ticks_frozen), false)?;
            self.registry
                .set_entity_data(id, 6, MetadataValue::Pose(i32::from(s.pose)), false)?;
            self.sync_sprint_modifier(id, s.shared_flags & 0x08 != 0);
            if let Some(pending) = self.pending_metadata.get_mut(&id) {
                pending.flags = s.shared_flags;
                pending.pose = s.pose;
            }
            Ok(())
        })();
        let result = result.and(sync_result);
        if result.is_err() {
            if let Some(disconnect) = self.disconnects.get(&id) {
                disconnect.send_replace(Some("disconnect.disconnected"));
            }
        }
        self.player_motion_runtime.players.insert(id, entry);
        result
    }
}
