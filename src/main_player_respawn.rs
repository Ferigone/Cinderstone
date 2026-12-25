// SPDX-License-Identifier: GPL-2.0-only
//! `PlayerList.respawn` for a dead player.
//!
//! The original replaces the `ServerPlayer` and keeps its connection and entity
//! ID. Here the state of the same registered player is reset in place, and the
//! fields that `ServerPlayer.restoreFrom` copies survive.
//!
//! Until the chunks around the spawn are loaded, the player has no body and its
//! movement is ignored. No bed or respawn anchor sets a personal respawn point
//! yet, so everyone returns to the world spawn.
use super::*;
use mc121_rust::{
    combat::attributes::PlayerAttribute,
    main_player_motion::PlayerMotion,
    player_data::LastDeathLocation,
    player_movement::TeleportCause,
    respawn_position::{respawn_position, RespawnFacts, RespawnWorld},
};

struct SpawnColumns<'a>(&'a mut WorldBackend);
impl RespawnWorld for SpawnColumns<'_> {
    fn block(&mut self, x: i32, y: i32, z: i32) -> Result<u32> { self.0.block(x, y, z) }
    fn min_y(&self) -> i32 { world::MIN_Y }
    fn max_y(&self) -> i32 { world::MAX_Y }
}

/// The end of `CommonPlayerSpawnInfo`: the last death, no portal cooldown.
pub(super) fn write_last_death(w: &mut Writer, location: Option<&LastDeathLocation>) {
    w.bool(location.is_some());
    if let Some(location) = location {
        let [x, y, z] = location.position;
        w.string(&location.dimension).i64(pack_position(x, y, z));
    }
    w.varint(0);
}

impl Server {
    /// The client command `PERFORM_RESPAWN`. Answers the new position, or
    /// `None` for a player who is alive.
    pub(super) async fn respawn_player(&self, id: i32, requested_view: i32) -> Result<Option<Position>> {
        let (is_debug_world, is_flat_world) = match &self.level {
            Some(level) => level.lock().await.overworld_generator_flags()?,
            None => (false, true),
        };
        let _operation = self.chat_dispatch.lock().await;
        let difficulty = self.current_difficulty_packet()?;
        let permissions = self.administration_permission_packets(id)?;
        let spawn = self.world_spawn()?;
        let (border_packet, bounds) = {
            let border = self.border.read().map_err(|_| anyhow!("world border lock poisoned"))?;
            let now = self.epoch.elapsed().as_millis() as i64;
            (main_border_login::initialize(&border, now), border.bounds(now))
        };
        let mut world = self.world.write().await;
        let mut players = self.players.write().map_err(|_| anyhow!("player registry lock poisoned"))?;
        let players = &mut *players;
        if !players.is_dead(id) || !players.player_motion_runtime.contains(id) {
            return Ok(None);
        }
        let old = players.registry.get(id).context("respawning player missing")?.clone();
        let uuid = old.profile.uuid;
        let rules = &players.world_context.rules;
        let keep = rules.boolean("keepInventory").context("keepInventory missing")? || old.gamemode == 3
            || players.player_combat.players.get(&id).is_some_and(|state| state.drops_kept);
        let border = CollisionBorder { min_x: bounds.min_x, min_z: bounds.min_z, max_x: bounds.max_x, max_z: bounds.max_z };
        let position = players.world_spawn_position(&mut world, spawn, border)?;

        // new ServerPlayer, then restoreFrom.
        let mut player = PlayerState::new(id, old.profile.clone(), position)?;
        player.gamemode = old.gamemode;
        player.listed = old.listed;
        player.latency = old.latency;
        player.display_name = old.display_name.clone();
        player.chat_session = old.chat_session.clone();
        player.metadata.skin_parts = old.metadata.skin_parts;
        player.metadata.main_hand = old.metadata.main_hand;
        if let Some(score) = old.entity_data.get(16).filter(|_| keep) {
            player.entity_data.set(16, score.clone(), false)?;
        }
        let previous = players.player_lifecycle.get(&uuid).context("respawning lifecycle missing")?;
        let mut lifecycle = PlayerLifecycle::new(previous.dimension.clone(), player.gamemode)?;
        if keep { lifecycle.experience = previous.experience.clone(); }
        lifecycle.enchantment_seed = previous.enchantment_seed.clone();
        lifecycle.recipe_book_nbt = previous.recipe_book_nbt.clone();
        lifecycle.last_death_location = previous.last_death_location.clone();
        lifecycle.java_source_nbt = previous.java_source_nbt.clone();
        lifecycle.java_stats_json = previous.java_stats_json.clone();
        lifecycle.advancements_json = previous.advancements_json.clone();

        // ServerPlayer.restoreFrom: base values stay, effects do not.
        let effects = players.player_effects.get(&id).context("respawning effect owner missing")?.respawned();
        player.attributes = Default::default();
        player.entity_data.set(9, MetadataValue::Float(effects.attributes.value(PlayerAttribute::MaxHealth) as f32), false)?;
        let math = players.math_random.as_ref().context("actual global Math.random owner missing")?;
        let constructor_math = [math.next_f64()?, math.next_f64()?, math.next_f64()?];
        let mut listener = players.player_motion_runtime.players.remove(&id).context("respawning motion missing")?.motion.listener;
        players.player_motion_runtime.register_native(&player, &lifecycle, &effects, Vec3::ZERO, constructor_math)?;
        let motion = &mut players.player_motion_runtime.players.get_mut(&id).context("respawned motion missing")?.motion;
        players.player_effects.insert(id, effects);
        listener.reset_position(position_vec(position));
        listener.client_is_floating = false;
        listener.above_ground_ticks = 0;
        let teleport = listener.teleport(motion.transform(), TeleportCause::External);
        motion.listener = listener;
        players.player_food_runtime.remove(id);
        players.player_food_runtime.register_native(&player, &lifecycle)?;
        players.item_use_runtime.remove(id);
        players.item_use_runtime.register_native(&player)?;
        players.player_random.insert(id, random_seed::create_random()?);
        players.experience_runtime.start_new_life(id);
        // Its criteria are recorded anew.
        players.scoreboard_trackers.remove(&id);
        players.player_combat.players.insert(id, main_player_damage::PlayerCombatState::respawned());
        players.native_body_ready.remove(&id);
        players.flying.remove(&id);
        players.dig_sessions.remove(&id);
        players.pending_metadata.remove(&id);
        players.motion.insert(id, PlayerMotionTracker::new(id, position)?);

        let snapshot = self.world_snapshot_locked(players)?;
        let mut packets = vec![
            main_gamemode::abilities_packet(&lifecycle.abilities),
            Packet { id: 0x47, payload: encoded(|w| {
                w.varint(self.fixtures.dimension).string("minecraft:overworld").i64(self.seed_hash)
                    .i8(player.gamemode as i8).u8(255).bool(is_debug_world).bool(is_flat_world);
                write_last_death(w, lifecycle.last_death_location.as_ref());
                w.u8(0);
            }) },
            PlayerMotion::teleport_packet(teleport),
            Self::spawn_packet(spawn),
            difficulty,
            Packet { id: 0x5c, payload: encoded(|w| {
                w.f32(lifecycle.experience.progress).varint(lifecycle.experience.level).varint(lifecycle.experience.total);
            }) },
            border_packet,
            Packet { id: 0x64, payload: snapshot.time_payload.to_vec() },
            Self::spawn_packet(spawn),
        ];
        packets.extend(snapshot.weather_packets(false));
        packets.push(weather_packet(13, 0.));
        packets.extend(permissions);
        players.player_lifecycle.insert(uuid, lifecycle);

        let events = &self.entity_events;
        if !old.removed {
            let event = players.registry.replace(PlayerState { removed: true, ..old })?;
            players.publish(event, events);
        }
        let _ = events.send(PlayerEvent::LeftLevel { recipient: id, packets: Arc::new(packets) });
        players.item_runtime.move_player(id, position_vec(position))?;
        let chunk = ((position.x.floor() as i32).div_euclid(16), (position.z.floor() as i32).div_euclid(16));
        if let Some(previous) = players.player_chunks.insert(id, chunk).filter(|previous| *previous != chunk) {
            players.chunk_runtime.manager.player_move(id, previous, chunk)?;
        }
        players.chunk_transports.get_mut(&id).context("respawning chunk transport missing")?.reset_view()?;
        let observer = players.observer_for(id, position, requested_view, self.options.view_distance)?;
        players.observers.insert(id, observer);
        players.queue_chunk_view(id, chunk, entity_tracking::player_view_distance(requested_view, self.options.view_distance), true, events)?;
        players.containers.get(&id).context("respawning inventory missing")?.transact(|menu| {
            if !keep {
                for slot in mc121_rust::living_entities::death_loot::JAVA_INVENTORY_TO_MENU_SLOT {
                    menu.set_inventory_slot(slot, ItemStack::empty())?;
                }
                menu.inventory.set_selected_hotbar(0)?;
            }
            let sync = menu.full_sync();
            Ok(((), vec![sync]))
        })?;
        // The others see the new body, and the player gets its own data.
        let event = players.registry.replace(player)?;
        players.publish(event, events);
        players.publish_reconcile(id, events)?;
        println!("{}", json!({"event":"player_respawned","entity_id":id,"position":[position.x,position.y,position.z],"kept_inventory":keep}));
        Ok(Some(position))
    }
}

impl LivePlayers {
    /// `ServerPlayer.adjustSpawnLocation` around the world spawn, facing south. The start
    /// of the search comes from a random source of its own.
    pub(super) fn world_spawn_position(&self, world: &mut WorldBackend,
        spawn: mc121_rust::commands::setworldspawn_command::WorldSpawn, border: CollisionBorder) -> Result<Position> {
        let (x, z) = (f64::from(spawn.x), f64::from(spawn.z));
        let facts = RespawnFacts {
            spawn: [spawn.x, spawn.y, spawn.z],
            spawn_radius: self.world_context.rules.integer("spawnRadius").context("spawnRadius missing")?,
            distance_to_border: (x - border.min_x).min(border.max_x - x).min(z - border.min_z).min(border.max_z - z),
            adventure_default: self.game_modes.default_mode == 2,
        };
        let mut spread = random_seed::create_random()?;
        let [x, y, z] = respawn_position(&mut SpawnColumns(world), &facts, |bound| Ok(spread.next_bounded_i32(bound)?))?;
        Ok(Position { x, y, z, yaw: 0., pitch: 0., on_ground: false })
    }
    /// The first position of a player without saved data. An imported world may lack
    /// a chunk of the search; its players then start above the shared spawn.
    pub(super) fn new_player_position(&self, world: &mut WorldBackend,
        spawn: mc121_rust::commands::setworldspawn_command::WorldSpawn, border: CollisionBorder) -> Position {
        self.world_spawn_position(world, spawn, border).unwrap_or_else(|error| {
            main_world_interactions::report_once("spawn_search_unavailable", &format!("{error:#}"));
            Position { x: f64::from(spawn.x) + 0.5, y: f64::from(spawn.y) + 1., z: f64::from(spawn.z) + 0.5,
                yaw: 0., pitch: 0., on_ground: false }
        })
    }
    /// Give a respawned player its body once the chunks around it are loaded.
    pub(super) fn admit_respawned_body(&mut self, id: i32, world: &WorldBackend) -> Result<()> {
        if !self.combat(id)?.respawning { return Ok(()) }
        let physical = self.player_motion_runtime.physical(id).context("respawned body missing")?;
        let bounds = physical.bounds.inflate(Vec3::new(17., 17., 17.));
        let chunk = |value: f64| mc121_rust::entity_state::java_floor(value).div_euclid(16);
        if self.chunk_runtime.certify_current_native_full(world, (chunk(bounds.min_x), chunk(bounds.min_z)),
            (chunk(bounds.max_x), chunk(bounds.max_z))).is_err() {
            return Ok(());
        }
        self.combat(id)?.respawning = false;
        self.native_body_ready.insert(id);
        Ok(())
    }
}

pub(super) fn position_vec(position: Position) -> Vec3 {
    Vec3::new(position.x, position.y, position.z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence_smoke::{scratch, test_server};

    #[tokio::test]
    async fn new_players_spread_around_the_spawn_by_the_rule() {
        let folder = scratch("spawn-position");
        let server = test_server(&folder).await;
        let spawn = server.world_spawn().unwrap();
        let (_, border) = server.dig_context().unwrap();
        let mut world = server.world.write().await;
        let mut players = server.players.write().unwrap();
        let start = |players: &LivePlayers, world: &mut WorldBackend, border| {
            let at = players.new_player_position(world, spawn, border);
            assert_eq!((at.y, at.yaw, at.pitch), (64., 0., 0.));
            ((at.x - 8.5) as i32, (at.z - 8.5) as i32)
        };
        let found = (0..200).map(|_| start(&players, &mut world, border)).collect::<BTreeSet<_>>();
        assert!(found.len() > 20 && found.iter().all(|(x, z)| x.abs() <= 10 && z.abs() <= 10), "{found:?}");
        players.world_context.rules.set("spawnRadius", mc121_rust::world_rules::RuleValue::Integer(0)).unwrap();
        assert_eq!(start(&players, &mut world, border), (0, 0));
        // A nearby border overrides the rule with a radius of 1.
        let border = CollisionBorder { min_x: 7., min_z: 7., max_x: 10., max_z: 10. };
        let found = (0..200).map(|_| start(&players, &mut world, border)).collect::<BTreeSet<_>>();
        assert!(found.len() > 4 && found.iter().all(|(x, z)| x.abs() <= 1 && z.abs() <= 1), "{found:?}");
        drop((players, world));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
