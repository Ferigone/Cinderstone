// SPDX-License-Identifier: GPL-2.0-only
//! Main's side of what worn equipment does by itself: the enchantments that
//! act on the place where a player stands, whose rules are in
//! `combat::location_effects`, and the equip sounds.
//!
//! These effects never end a tick or a connection: a failure is logged once.
use super::main_player_motion_hooks::{effects::PlayerMotionBroadcast, emit_motion_broadcast};
use super::*;
use mc121_rust::{
    combat::location_effects::{self, Standing},
    container::EquippedStack,
    entity_move,
    entity_state::EntityPhysicalState,
    equipment::{equipable, EquipmentSlot},
    loot::enchant::item_enchantment_level,
    main_player_motion::PlayerMotion,
    player_effects::PlayerEffects,
};

const FEET_SLOT: usize = 8;
const FEET_BROKEN: u8 = 52;
const SOUL_PARTICLE: i32 = 38;

/// `Enchantment.matchingSlot`: Soul Speed works on the feet only.
pub(super) fn soul_speed_level(stack: &ItemStack, slot: EquipmentSlot) -> Result<i32> {
    if slot != EquipmentSlot::Feet || stack.is_empty() {
        return Ok(0);
    }
    Ok(item_enchantment_level(stack, "minecraft:soul_speed")?)
}

fn soul_particle_packet(at: Vec3, velocity: Vec3) -> Packet {
    let mut out = Writer::new();
    out.bool(false).f64(at.x).f64(at.y).f64(at.z)
        .f32(velocity.x as f32).f32(velocity.y as f32).f32(velocity.z as f32)
        .f32(1.).i32(0).varint(SOUL_PARTICLE);
    Packet { id: 0x29, payload: out.into_inner() }
}

fn logged(result: Result<()>) {
    if let Err(error) = result {
        main_world_interactions::report_once("location_effect_unavailable", &format!("{error:#}"));
    }
}

impl LivePlayers {
    fn standing(&self, world: &mut WorldBackend, body: &EntityPhysicalState) -> Result<Standing> {
        let block = entity_move::on_position_in(body, location_effects::MOVEMENT_BLOCK_OFFSET, |p| world.block(p.0, p.1, p.2))?;
        let abilities = &self.player_lifecycle.get(&body.uuid).context("location effect abilities missing")?.abilities;
        Ok(Standing {
            flying: abilities.flying || body.shared_flags & 0x80 != 0,
            passenger: body.vehicle.is_some(),
            on_ground: body.on_ground(),
            on_soul_block: location_effects::is_soul_speed_block(world.block(block.0, block.1, block.2)?),
        })
    }
    fn boots(&self, id: i32) -> Result<ItemStack> {
        self.containers.get(&id).context("location effect inventory missing")?
            .read(|menu| menu.inventory.slot(FEET_SLOT).cloned())?.context("feet slot missing")
    }

    /// `EnchantmentHelper.runLocationChangedEffects` for the worn boots.
    fn run_boots(&mut self, id: i32, world: &mut WorldBackend, body: &EntityPhysicalState,
        events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let boots = self.boots(id)?;
        if boots.is_empty() { return Ok(()); }
        let frost_walker = item_enchantment_level(&boots, "minecraft:frost_walker")?;
        let level = soul_speed_level(&boots, EquipmentSlot::Feet)?;
        if (frost_walker, level) == (0, 0) { return Ok(()); }
        let at = self.standing(world, body)?;
        let PlayerEffects { attributes, location, .. } = self.player_effects.get_mut(&id).context("location effect owner missing")?;
        if frost_walker > 0 && at.on_ground { location.discs.push((body.position_vec(), frost_walker)); }
        if level == 0 { return Ok(()); }
        let roll = self.item_runtime.world_random_mut().next_f32();
        if location.run_soul_speed(level, at, roll, attributes) {
            self.wear_item(id, FEET_SLOT, 1, FEET_BROKEN, events)?;
        }
        Ok(())
    }
    /// `LivingEntity.onChangedBlock`.
    pub(super) fn run_location_effects(&mut self, id: i32, world: &mut WorldBackend, body: &EntityPhysicalState,
        events: &broadcast::Sender<PlayerEvent>) {
        logged(self.run_boots(id, world, body, events));
    }
    /// The `lastPos` check of `LivingEntity.baseTick`.
    pub(super) fn enter_block(&mut self, id: i32, world: &mut WorldBackend, body: &EntityPhysicalState,
        events: &broadcast::Sender<PlayerEvent>) {
        let entered = !self.is_dead(id)
            && self.player_effects.get_mut(&id).is_some_and(|effects| effects.location.enter_block(body.block_position));
        if entered { self.run_location_effects(id, world, body, events); }
    }
    /// `LivingEntity.detectEquipmentUpdates`: the attributes and the location
    /// effects of replaced stacks. Java runs the latter once per modifier.
    pub(super) fn update_equipment(&mut self, id: i32, world: &mut WorldBackend, body: &EntityPhysicalState,
        events: &broadcast::Sender<PlayerEvent>) {
        for replaced in self.update_equipment_attributes(id) {
            if replaced.slot != EquipmentSlot::Feet { continue; }
            for _ in 0..replaced.new_modifiers { self.run_location_effects(id, world, body, events); }
            // The remembered stack is copied after the runs, which may have worn it.
            logged((|| {
                let worn = self.player_equipment(id)?.get(replaced.slot).clone();
                let effects = self.player_effects.get_mut(&id).context("location effect owner missing")?;
                effects.last_equipment.set(replaced.slot, worn);
                Ok(())
            })());
        }
    }
    /// `LivingEntity.onEquipItem` for the stacks a menu click or a creative
    /// slot put on. The game events EQUIP and UNEQUIP have no listener here.
    pub(super) fn stacks_equipped(&mut self, id: i32, stacks: &[EquippedStack], events: &broadcast::Sender<PlayerEvent>) {
        for equipped in stacks {
            let Some((slot, sound)) = equipable(&equipped.new) else { continue };
            let Some(body) = self.player_motion_runtime.physical(id) else { return };
            if slot != equipped.slot || body.first_tick { continue; }
            let at = body.position_vec();
            logged((|| {
                let seed = self.player_random.get_mut(&id).context("equip sound random missing")?.next_i64();
                self.play_seeded_player_sound(None, at, sound, (1., 1.), seed, events)
            })());
        }
    }
    /// `EnchantmentHelper.tickEffects`: the particles and the sound.
    pub(super) fn tick_location_effects(&mut self, id: i32, world: &mut WorldBackend, motion: &PlayerMotion,
        events: &broadcast::Sender<PlayerEvent>) {
        logged((|| {
            if soul_speed_level(&self.boots(id)?, EquipmentSlot::Feet)? == 0 { return Ok(()); }
            let body = &motion.physical;
            let at = self.standing(world, body)?;
            let shown = location_effects::soul_speed_tick(at, body.tick_count, motion.known_movement);
            if shown {
                let random = self.player_random.get_mut(&id).context("location effect random missing")?;
                let (origin, velocity) = location_effects::soul_particle(body.position_vec(), body.width, motion.known_movement, || random.next_f64());
                emit_motion_broadcast(&self.registry, events, body, PlayerMotionBroadcast {
                    packet: soul_particle_packet(origin, velocity), origin, radius: 32., excluded: None, use_block_center: true,
                })?;
            }
            let heard = location_effects::soul_speed_sound(self.item_runtime.world_random_mut().next_f32());
            if shown && heard {
                let random = self.player_random.get_mut(&id).context("location effect random missing")?;
                let pitch = random.next_f32() * (1.0_f32 - 0.6) + 0.6;
                self.play_player_sound_at(None, body.position_vec(), "particle.soul_escape", (0.6, pitch), events)?;
            }
            Ok(())
        })());
    }
}

impl Server {
    /// The `ReplaceDisk` of Frost Walker for the steps of this packet or tick.
    /// It edits the level, so it waits until the body of the player is back.
    pub(super) fn freeze_discs_locked(&self, world: &mut WorldBackend, players: &mut LivePlayers, now: i64, border: CollisionBorder) {
        let discs = players.player_effects.values_mut()
            .flat_map(|effects| std::mem::take(&mut effects.location.discs)).collect::<Vec<_>>();
        if discs.is_empty() { return; }
        logged((|| {
            let ice = placement::block_named("minecraft:frosted_ice")?;
            for (position, level) in discs {
                for at in location_effects::frost_walker_disc(position, level) {
                    let chunk = (at.0.div_euclid(16), at.2.div_euclid(16));
                    if can_freeze(world, at)? && main_block_ticks::MainBlockRuntime::halo_ready(&players.chunk_runtime, chunk) && main_world_interactions::unobstructed_by_native_entities(players, ice, at)? {
                        players.freeze_water(world, at, now, border, &self.entity_events)?;
                    }
                }
            }
            Ok(())
        })());
        logged(self.finish_block_phase(world, players, now, border));
    }
}
/// A water source with air above it.
fn can_freeze(world: &mut WorldBackend, at: (i32, i32, i32)) -> Result<bool> {
    if !(world::MIN_Y..world::MAX_Y).contains(&at.1) { return Ok(false); }
    let above = world.block(at.0, at.1 + 1, at.2)?;
    Ok(world.block(at.0, at.1, at.2)? == placement::block_named("minecraft:water")?
        && entity_move::block_facts(above)?.air())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::{
        combat::attributes::PlayerAttribute, entity::PlayerProfile, loot::enchant::{enchant, new_stack}, placement::block_named,
        world_rules::WorldRules,
    };

    const ID: i32 = 42;

    /// A survival player on the ground at (0.5, 64, 0.5).
    async fn standing_player(events: &broadcast::Sender<PlayerEvent>) -> Result<LivePlayers> {
        let capture = fixtures(&Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/configuration.json")).await?;
        let mut players = LivePlayers::new(LegacyRandomSource::new(1), LegacyRandomSource::new(2),
            WorldContext::new(capture.dimension_facts, WorldRules::default(), WeatherState::default()), 2, true, events.clone());
        let position = Position { x: 0.5, y: 64., z: 0.5, yaw: 0., pitch: 0., on_ground: true };
        let mut player = PlayerState::new(ID, PlayerProfile::offline("Soul")?, position)?;
        player.gamemode = 0;
        player.entity_data.set(9, MetadataValue::Float(20.), false)?;
        let uuid = player.profile.uuid;
        let lifecycle = PlayerLifecycle::new("minecraft:overworld", 0)?;
        players.player_motion_runtime.register_native(&player, &lifecycle, &Default::default(), Vec3::ZERO, [0.1, 0.2, 0.3])?;
        players.player_effects.insert(ID, Default::default());
        players.registry.register(player)?;
        players.register_runtime_player(ID, position, 1, LegacyRandomSource::new(9), uuid)?;
        players.player_lifecycle.insert(uuid, lifecycle);
        players.containers.insert(ID, SharedContainer::new().0);
        Ok(players)
    }
    fn wear(players: &LivePlayers, item: &str) -> Result<()> {
        let mut boots = new_stack(item)?;
        enchant(&mut boots, "minecraft:soul_speed", 3)?;
        players.containers[&ID].transact(|menu| Ok((menu.set_inventory_slot(FEET_SLOT, boots)?, vec![])))
    }
    fn efficiency(players: &LivePlayers) -> f64 {
        players.player_effects[&ID].attributes.value(PlayerAttribute::MovementEfficiency)
    }

    fn soul_soil_at_origin() -> Result<WorldBackend> {
        let mut flat = world::FlatWorld::new(0, 1, 10, 9, 39);
        flat.set_block(0, 63, 0, block_named("minecraft:soul_soil")?);
        Ok(WorldBackend::Fixture(flat))
    }

    #[tokio::test]
    async fn boots_work_from_the_equipment_update_until_they_are_taken_off() -> Result<()> {
        let (events, _sent) = broadcast::channel(64);
        let mut players = standing_player(&events).await?;
        let mut world = soul_soil_at_origin()?;
        let mut body = players.player_motion_runtime.physical(ID).unwrap().clone();

        // Entering the block without boots draws nothing from the level random.
        let untouched = LegacyRandomSource::new(1).state48();
        players.enter_block(ID, &mut world, &body, &events);
        assert_eq!(players.item_runtime.world_random_mut().state48(), untouched);

        // Armor, toughness and knockback resistance: three runs, one draw each.
        wear(&players, "minecraft:netherite_boots")?;
        players.update_equipment(ID, &mut world, &body, &events);
        assert_eq!(efficiency(&players), 1.);
        let mut expected = LegacyRandomSource::new(1);
        for _ in 0..3 { expected.next_f32(); }
        assert_eq!(players.item_runtime.world_random_mut().state48(), expected.state48());

        body.set_position(Vec3::new(1.5, 64., 0.5));
        body.supporting_block = None;
        players.enter_block(ID, &mut world, &body, &events);
        assert_eq!(efficiency(&players), 0.);
        body.set_position(Vec3::new(0.5, 64., 0.5));
        players.enter_block(ID, &mut world, &body, &events);
        assert_eq!(efficiency(&players), 1.);

        players.containers[&ID].transact(|menu| Ok((menu.set_inventory_slot(FEET_SLOT, ItemStack::empty())?, vec![])))?;
        players.update_equipment(ID, &mut world, &body, &events);
        assert_eq!(efficiency(&players), 0.);
        Ok(())
    }

    #[tokio::test]
    async fn every_twenty_fifth_step_wears_the_boots() -> Result<()> {
        let (events, _sent) = broadcast::channel(64);
        let mut players = standing_player(&events).await?;
        let mut world = soul_soil_at_origin()?;
        let body = players.player_motion_runtime.physical(ID).unwrap().clone();
        wear(&players, "minecraft:diamond_boots")?;
        for _ in 0..500 { players.run_location_effects(ID, &mut world, &body, &events); }
        let mut random = LegacyRandomSource::new(1);
        let expected = (0..500).filter(|_| random.next_f32() < 0.04).count() as i32;
        let worn = players.containers[&ID].read(|menu| menu.inventory.slot(FEET_SLOT).unwrap().damage_value())??;
        assert!(worn > 0);
        assert_eq!(worn, expected);
        Ok(())
    }
    #[tokio::test]
    async fn an_equip_sound_reaches_the_wearer_with_a_seed_of_its_own_random() -> Result<()> {
        let (events, mut sent) = broadcast::channel(64);
        let mut players = standing_player(&events).await?;
        let put_on = |slot, item: &str| -> Result<_> { Ok(EquippedStack { slot, new: new_stack(item)? }) };
        let stacks = [
            put_on(EquipmentSlot::Chest, "minecraft:elytra")?,
            EquippedStack { slot: EquipmentSlot::Feet, new: ItemStack::empty() },
            // A shield has its sound in the offhand only, and stone has none.
            put_on(EquipmentSlot::OffHand, "minecraft:stone")?,
        ];
        players.stacks_equipped(ID, &stacks, &events);
        assert!(sent.try_recv().is_err(), "nothing sounds before the first tick");
        players.player_motion_runtime.players.get_mut(&ID).unwrap().motion.physical.first_tick = false;
        players.stacks_equipped(ID, &stacks, &events);
        let PlayerEvent::WorldAudience { recipients, packets } = sent.try_recv()? else { bail!("no equip sound") };
        assert_eq!((recipients.as_slice(), packets[0].id), ([ID].as_slice(), 0x68));
        let mut sound = Reader::new(&packets[0].payload);
        assert_eq!((sound.varint()?, sound.varint()?), (70, 7));
        assert_eq!((sound.i32()?, sound.i32()?, sound.i32()?), (4, 512, 4));
        assert_eq!((sound.f32()?, sound.f32()?, sound.i64()?), (1., 1., LegacyRandomSource::new(9).next_i64()));
        assert!(sent.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn frost_walker_acts_only_on_the_ground() -> Result<()> {
        let (events, _sent) = broadcast::channel(64);
        let mut players = standing_player(&events).await?;
        let mut world = soul_soil_at_origin()?;
        let mut body = players.player_motion_runtime.physical(ID).unwrap().clone();
        let mut boots = new_stack("minecraft:diamond_boots")?;
        enchant(&mut boots, "minecraft:frost_walker", 2)?;
        players.containers[&ID].transact(|menu| Ok((menu.set_inventory_slot(FEET_SLOT, boots)?, vec![])))?;
        body.set_on_ground(false);
        players.enter_block(ID, &mut world, &body, &events);
        assert_eq!(players.player_effects[&ID].location.discs, []);
        body.set_on_ground(true);
        body.set_position(Vec3::new(1.5, 64., 0.5));
        players.enter_block(ID, &mut world, &body, &events);
        players.enter_block(ID, &mut world, &body, &events);
        assert_eq!(players.player_effects[&ID].location.discs, [(Vec3::new(1.5, 64., 0.5), 2)]);
        Ok(())
    }

    /// Frosted ice from the step of a player until it is water again.
    #[tokio::test]
    async fn frosted_ice_ages_melts_and_survives_a_save() -> Result<()> {
        use crate::persistence_smoke::{join, scratch, test_server};
        use main_world_interactions::MainInteractionResult;
        use mc121_rust::world_interactions;
        let folder = scratch("frost-walker");
        let server = test_server(&folder).await;
        join(&server, 1, "Walker");
        let spawn = server.world_spawn()?;
        server.set_default_spawn(&mut server.players.write().unwrap(), spawn)?;
        server.execute_gamerule_command("gamerule spawnChunkRadius 4", None, 4)?;
        server.poll_chunk_runtime().await?;
        let (ice, water) = (block_named("minecraft:frosted_ice")?, block_named("minecraft:water")?);
        let border = CollisionBorder { min_x: -1e7, min_z: -1e7, max_x: 1e7, max_z: 1e7 };
        // A basin of three by three sources in the floor.
        let basin = (7..10).flat_map(|x| (7..10).map(move |z| (x, 63, z))).collect::<Vec<_>>();
        let count = |world: &mut WorldBackend, name: &str| -> usize {
            basin.iter().filter(|at| placement::placement_block_name(world.block(at.0, at.1, at.2).unwrap()).unwrap() == name).count()
        };
        {
            let mut world = server.world.write().await;
            let mut players = server.players.write().unwrap();
            let events = basin.iter().map(|&position| world_interactions::InteractionEvent::Write {
                position, old_state: 9, state: water, flags: 2 }).collect();
            let plan = world_interactions::InteractionPlan { events,
                read_set: basin.iter().map(|at| (*at, 9)).collect(), changed_positions: basin.iter().copied().collect() };
            assert_eq!(server.commit_world_interaction(&mut world, &mut players, -1, plan)?, MainInteractionResult::Applied);
            players.player_effects.insert(1, Default::default());
            players.player_effects.get_mut(&1).unwrap().location.discs.push((Vec3::new(8.5, 64., 8.5), 1));
            let now = server.clock.read().unwrap().game_time;
            server.freeze_discs_locked(&mut world, &mut players, now, border);
            for at in &basin { assert_eq!(world.block(at.0, at.1, at.2)?, ice); }
            assert_eq!(world.block(6, 63, 8)?, 9);
            assert_eq!(players.block_runtime.pending_count(), 9);
            players.registry.remove(1);
        }
        // The save keeps the ice and the ticks that wait for it.
        server.save().await?;
        let saved: SavedWorld = serde_json::from_slice(&std::fs::read(folder.join("world.json"))?)?;
        assert_eq!(saved.changes.iter().filter(|block| block.state == ice).count(), 9);
        {
            let mut players = server.players.write().unwrap();
            let mut loaded = main_block_ticks::MainBlockRuntime::from_checkpoint(saved.block_ticks.unwrap(), true)?;
            assert_eq!(loaded.pending_count(), 9);
            loaded.install_falling_owner(main_falling_block_damage::NativeFallingDamageTypes::capture(&server.fixtures)?)?;
            loaded.install_concrete_powder_owner(main_falling_block_powder::NativeConcretePowderOwner::capture(&server.fixtures)?)?;
            players.block_runtime = loaded;
        }
        // No ice acts in the first three seconds.
        let mut left = vec![];
        for tick in 1..4000 {
            server.clock.write().unwrap().advance();
            server.tick_block_world().await?;
            server.drain_world_interaction_phase().await?;
            server.tick_fluid_world().await?;
            server.drain_world_interaction_phase().await?;
            let mut world = server.world.write().await;
            if tick < 60 { for at in &basin { assert_eq!(world.block(at.0, at.1, at.2)?, ice, "{tick}"); } }
            left.push(count(&mut world, "minecraft:frosted_ice"));
            if left.last() == Some(&0) { break; }
        }
        assert_eq!(left.last(), Some(&0), "ice is left");
        assert!(left.is_sorted_by(|before, after| before >= after), "{left:?}");
        assert_eq!(count(&mut *server.world.write().await, "minecraft:water"), 9);
        std::fs::remove_dir_all(folder)?;
        Ok(())
    }

    /// A server that ticks blocks, fluids and entities around the spawn.
    async fn ticking_server(name: &str) -> Result<(PathBuf, Arc<Server>)> {
        use crate::persistence_smoke::{join, scratch, test_server};
        let folder = scratch(name);
        let server = test_server(&folder).await;
        join(&server, 1, "Walker");
        let spawn = server.world_spawn()?;
        server.set_default_spawn(&mut server.players.write().unwrap(), spawn)?;
        server.execute_gamerule_command("gamerule spawnChunkRadius 4", None, 4)?;
        server.poll_chunk_runtime().await?;
        Ok((folder, server))
    }
    async fn put(server: &Server, blocks: &[((i32, i32, i32), &str)]) -> Result<()> {
        use mc121_rust::world_interactions::{InteractionEvent, InteractionPlan};
        use mc121_rust::placement::PlannedBlockTick;
        let mut world = server.world.write().await;
        let mut players = server.players.write().unwrap();
        for (position, name) in blocks {
            let old_state = world.block(position.0, position.1, position.2)?;
            let state = block_named(name)?;
            let mut events = vec![InteractionEvent::Write { position: *position, old_state, state, flags: 2 }];
            if *name == "minecraft:sand" {
                events.push(InteractionEvent::ScheduleBlockTick(PlannedBlockTick { position: *position, state, delay: 2 }));
            }
            let plan = InteractionPlan { events,
                read_set: [(*position, old_state)].into(), changed_positions: [*position].into() };
            assert_eq!(server.commit_world_interaction(&mut world, &mut players, -1, plan)?, main_world_interactions::MainInteractionResult::Applied);
        }
        let now = server.clock.read().unwrap().game_time;
        server.finish_block_phase(&mut world, &mut players, now, BORDER)?;
        assert_eq!(players.world_interactions.pending_count(), 0);
        Ok(())
    }
    const BORDER: CollisionBorder = CollisionBorder { min_x: -1e7, min_z: -1e7, max_x: 1e7, max_z: 1e7 };
    async fn schedule(server: &Server, at: (i32, i32, i32), delay: i32) -> Result<()> {
        let mut world = server.world.write().await;
        let state = world.block(at.0, at.1, at.2)?;
        let now = server.clock.read().unwrap().game_time;
        let mut players = server.players.write().unwrap();
        let LivePlayers { block_runtime, fluid_runtime, chunk_runtime, .. } = &mut *players;
        block_runtime.prepare_halo(&world, chunk_runtime, (at.0.div_euclid(16), at.2.div_euclid(16)), now)?;
        block_runtime.mark_used();
        mc121_rust::block_ticks::schedule(&mut block_runtime.queue, at, state, now, delay,
            mc121_rust::tick::TickPriority::Normal, &mut fluid_runtime.sub_tick_order)?;
        Ok(())
    }
    async fn tick(server: &Server, count: usize) -> Result<()> {
        for _ in 0..count {
            server.clock.write().unwrap().advance();
            server.tick_block_world().await?;
            server.drain_world_interaction_phase().await?;
            server.tick_fluid_world().await?;
            server.drain_world_interaction_phase().await?;
            server.tick_item_world().await?;
        }
        Ok(())
    }
    async fn freeze(server: &Server, at: (i32, i32, i32), level: i32) {
        let mut world = server.world.write().await;
        let mut players = server.players.write().unwrap();
        players.player_effects.entry(1).or_default();
        players.player_effects.get_mut(&1).unwrap().location.discs
            .push((Vec3::new(f64::from(at.0) + 0.5, f64::from(at.1) + 1., f64::from(at.2) + 0.5), level));
        let now = server.clock.read().unwrap().game_time;
        server.freeze_discs_locked(&mut world, &mut players, now, BORDER);
    }
    async fn name_at(server: &Server, at: (i32, i32, i32)) -> String {
        let state = server.world.write().await.block(at.0, at.1, at.2).unwrap();
        placement::placement_block_name(state).unwrap().to_owned()
    }

    #[tokio::test]
    async fn ice_and_sand_tick_in_the_same_game_tick() -> Result<()> {
        let (folder, server) = ticking_server("ice-and-sand").await?;
        let basin = (7..10).flat_map(|x| (7..10).map(move |z| (x, 63, z))).collect::<Vec<_>>();
        put(&server, &basin.iter().map(|at| (*at, "minecraft:water")).collect::<Vec<_>>()).await?;
        put(&server, &[((6, 63, 8), "minecraft:sand"), ((8, 62, 8), "minecraft:sand")]).await?;
        freeze(&server, (8, 63, 8), 1).await;
        for at in &basin { assert_eq!(name_at(&server, *at).await, "minecraft:frosted_ice"); }
        // The sand ticks in every game tick, after the ice that waited longer.
        for round in 0..1500 {
            schedule(&server, (6, 63, 8), 1).await?;
            tick(&server, 1).await.with_context(|| format!("round {round}"))?;
        }
        for at in &basin { assert_eq!(name_at(&server, *at).await, "minecraft:water"); }
        assert_eq!(name_at(&server, (6, 63, 8)).await, "minecraft:sand");
        std::fs::remove_dir_all(folder)?;
        Ok(())
    }

    #[tokio::test]
    async fn sand_lands_on_and_beside_frosted_ice() -> Result<()> {
        let (folder, server) = ticking_server("sand-on-ice").await?;
        // Two pools: the sand falls on the ice of one and into the other.
        put(&server, &[((8, 63, 8), "minecraft:water"), ((12, 63, 8), "minecraft:water"), ((13, 63, 8), "minecraft:water")]).await?;
        freeze(&server, (8, 63, 8), 1).await;
        freeze(&server, (12, 63, 8), 1).await;
        put(&server, &[((13, 63, 8), "minecraft:water"), ((14, 63, 8), "minecraft:stone"),
            ((13, 63, 7), "minecraft:stone"), ((13, 63, 9), "minecraft:stone")]).await?;
        put(&server, &[((8, 66, 8), "minecraft:sand"), ((9, 66, 8), "minecraft:sand"), ((13, 66, 8), "minecraft:sand")]).await?;
        for x in [8, 9, 13] { schedule(&server, (x, 66, 8), 1).await?; }
        tick(&server, 40).await?;
        assert_eq!(name_at(&server, (8, 64, 8)).await, "minecraft:sand");
        assert_eq!(name_at(&server, (9, 64, 8)).await, "minecraft:sand");
        assert_eq!(name_at(&server, (13, 63, 8)).await, "minecraft:sand");
        std::fs::remove_dir_all(folder)?;
        Ok(())
    }

    /// An edit of a falling block next to a block whose callback it cannot run.
    #[tokio::test]
    async fn sand_beside_a_lamp_becomes_an_item_or_stays() -> Result<()> {
        let (folder, server) = ticking_server("sand-by-lamp").await?;
        put(&server, &[((9, 64, 8), "minecraft:redstone_lamp"), ((8, 66, 8), "minecraft:sand"),
            ((12, 65, 8), "minecraft:sand"), ((13, 65, 8), "minecraft:redstone_lamp")]).await?;
        schedule(&server, (8, 66, 8), 1).await?;
        schedule(&server, (12, 65, 8), 1).await?;
        tick(&server, 40).await?;
        assert_eq!(name_at(&server, (8, 64, 8)).await, "minecraft:air");
        assert_eq!(name_at(&server, (12, 65, 8)).await, "minecraft:sand");
        assert_eq!(server.players.read().unwrap().item_runtime.item_states().filter(|item| !item.removed).count(), 1);
        std::fs::remove_dir_all(folder)?;
        Ok(())
    }

    #[tokio::test]
    async fn water_from_ice_never_waits_for_a_block_tick() -> Result<()> {
        let (folder, server) = ticking_server("ice-at-the-edge").await?;
        // The outermost chunk that has its surroundings, once the ice is placed
        // and the loaded area is smaller.
        let edge = |server: &Server| {
            let players = server.players.read().unwrap();
            (0..64).find(|x| !main_block_ticks::MainBlockRuntime::halo_ready(&players.chunk_runtime, (x + 1, 0))).unwrap()
        };
        let before = edge(&server);
        let (inner, outer) = ((before * 16 - 1, 63, 8), (before * 16, 63, 8));
        put(&server, &[(inner, "minecraft:frosted_ice"), (outer, "minecraft:frosted_ice")]).await?;
        server.execute_gamerule_command("gamerule spawnChunkRadius 3", None, 4)?;
        for _ in 0..40 { server.poll_chunk_runtime().await?; }
        assert_eq!(edge(&server), before - 1);
        for _ in 0..3000 {
            if name_at(&server, inner).await == "minecraft:water" { break; }
            tick(&server, 1).await?;
        }
        assert_eq!(name_at(&server, inner).await, "minecraft:water");
        tick(&server, 30).await?;
        std::fs::remove_dir_all(folder)?;
        Ok(())
    }
}
