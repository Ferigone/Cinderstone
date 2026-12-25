// SPDX-License-Identifier: GPL-2.0-only
//! `ServerPlayer.die`: the death message, the drops, statistics and scores, the
//! open menus, and the 20 ticks until the body disappears.
//!
//! `living_entities::server_player_death::die` owns the order. Two things
//! differ from the original server. Open menus close here and not when the body
//! disappears, so their contents fall 20 ticks earlier. And a death out of the
//! build height loses its drops at once instead of letting them fall into the
//! void.
use super::*;
use crate::{
    main_block_break::StagedDrops,
    main_player_damage::{entity_event, system_chat, DamageSource},
};
use mc121_rust::{
    combat::{
        death_message::{death_message, weapon_display_name, Attacker, DeathEntry},
        enchantment_effects::has_vanishing_curse,
    },
    components::text::Component,
    item_entity::spawn_player_drop_with_factory,
    loot::sequences::RandomSequences,
    living_entities::{
        death_loot::JAVA_INVENTORY_TO_MENU_SLOT,
        death_tick::{tick_death, DeathTickHost},
        server_player_death::{self, DeathMessageVisibility, ResetStatistic, ServerPlayerDeathHost},
    },
    player_data::LastDeathLocation,
    player_effects,
    scoreboard::{hooks, names::player_holder, Visibility},
};

impl Server {
    /// Run `ServerPlayer.die` for everyone whose health ran out in this step. A
    /// failing part is logged: a death always completes.
    pub(super) fn process_deaths_locked(&self, world: &mut WorldBackend, players: &mut LivePlayers, now: i64, border: CollisionBorder) {
        let dying = players.player_combat.players.iter_mut()
            .filter_map(|(id, state)| Some((*id, state.died.take()?)))
            .collect::<Vec<_>>();
        for (id, source) in dying {
            let Some(player) = players.registry.get(id).cloned() else { continue };
            let failed = |part: &str, error: anyhow::Error| {
                eprintln!("{}", json!({"event":"player_death_incomplete","entity_id":id,"part":part,"reason":format!("{error:#}")}));
            };
            players.dig_sessions.remove(&id);
            players.item_use_runtime.remove(id);
            if let Err(error) = players.item_use_runtime.register_native(&player) {
                failed("item use", error);
            }
            let mut host = DeathHost { server: self, world, players, player: &player, now, border };
            if let Err(error) = server_player_death::die(&mut host, &source) {
                failed("die", error);
            }
            if let Err(error) = self.close_inventory_menu_with_context_locked(world, players, id, now, border,
                mc121_rust::container::MenuCloseContext::DeadOrDisconnected) {
                failed("inventory menu", error);
            }
            if let Err(error) = self.close_external_menus_locked(world, players, id, now, border) {
                failed("block menu", error);
            }
            println!("{}", json!({"event":"player_died","entity_id":id,"source":source.facts.name}));
        }
    }
}

struct DeathHost<'a> {
    server: &'a Server,
    world: &'a mut WorldBackend,
    players: &'a mut LivePlayers,
    player: &'a PlayerState,
    now: i64,
    border: CollisionBorder,
}
impl DeathHost<'_> {
    fn id(&self) -> i32 { self.player.entity_id }
    fn rule(&self, name: &str) -> Result<bool> {
        self.players.world_context.rules.boolean(name).with_context(|| format!("{name} missing"))
    }
    fn display_name(&self, id: i32) -> Option<Component> {
        let profile = &self.players.registry.get(id)?.profile;
        Component::from_json(&main_scoreboard::decorated_name(&self.players.gameplay.scoreboard, profile)).ok()
    }
    fn attacker(&self, source: &DamageSource) -> Result<Option<Attacker>> {
        let Some(entity) = source.entity else { return Ok(None) };
        if !entity.player {
            let name = Component::from_json(&json!({"translate":"entity.minecraft.falling_block"}))?;
            return Ok(Some(Attacker { entity_id: entity.id, name, weapon: None }));
        }
        let Some(name) = self.display_name(entity.id) else { return Ok(None) };
        let weapon = self.players.containers.get(&entity.id).context("killer inventory missing")?
            .read(|menu| weapon_display_name(menu.inventory.selected_stack(0)?))??;
        Ok(Some(Attacker { entity_id: entity.id, name, weapon }))
    }
    fn send(&self, recipients: Vec<i32>, packet: Packet) {
        if !recipients.is_empty() {
            let _ = self.server.entity_events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(recipients), packets: Arc::new(vec![packet]) });
        }
    }
    fn chat(&self, message: &Component, include: impl Fn(&PlayerState) -> bool) -> Result<()> {
        let recipients = self.players.registry.snapshot().iter()
            .filter(|player| self.players.chat.accepts_system_messages(player.entity_id) && include(player))
            .map(|player| player.entity_id).collect();
        self.send(recipients, system_chat(message, false)?);
        Ok(())
    }
    fn team_of(&self, name: &str) -> Option<String> {
        self.players.gameplay.scoreboard.players_team(name).map(|team| team.name.clone())
    }
    /// `LivingEntity.dropAllDeathLoot` for a player. The player loot table is
    /// empty, and `keepInventory` keeps the items and the experience.
    fn drop_everything(&mut self) -> Result<()> {
        if self.rule("doMobLoot")? {
            if let Some(sequences) = &mut self.players.random_sequences { roll_player_loot(sequences); }
        }
        if self.rule("keepInventory")? { return Ok(()); }
        let id = self.id();
        let lifecycle = self.players.player_lifecycle.get(&self.player.profile.uuid).context("dead lifecycle missing")?;
        let experience = death_experience(lifecycle.experience.level);
        let inventory = self.players.containers.get(&id).context("dead inventory missing")?.clone();
        let stacks = inventory.read(|menu| {
            let mut stacks = Vec::new();
            for slot in JAVA_INVENTORY_TO_MENU_SLOT {
                let stack = menu.inventory.slot(slot).context("inventory slot missing")?;
                if !stack.is_empty() && !has_vanishing_curse(stack)? { stacks.push(stack.clone()); }
            }
            anyhow::Ok(stacks)
        })??;
        // The items leave the inventory only once their entities exist.
        let clear = || inventory.transact(|menu| {
            for slot in JAVA_INVENTORY_TO_MENU_SLOT { menu.set_inventory_slot(slot, ItemStack::empty())?; }
            Ok(((), vec![]))
        });
        let position = self.player.position;
        if (stacks.is_empty() && experience <= 0) || !(f64::from(world::MIN_Y)..=f64::from(world::MAX_Y)).contains(&position.y) {
            return clear();
        }
        let mut drop = self.players.certify_player_drop(self.world, self.player.profile.uuid, position,
            self.player.metadata.pose, self.now, self.border, &self.server.entity_events)?;
        drop.around = true;
        let first_id = self.server.entities.load(Ordering::Acquire);
        let mut staged = StagedDrops::new(self.players, first_id)?;
        let mut random = self.players.player_random.get(&id).context("dead player RNG missing")?.clone();
        for stack in stacks {
            if let Some((state, entity_random)) = spawn_player_drop_with_factory(staged.next_id, drop, stack,
                &mut random, &mut staged.level_random, || Ok(random_seed::create_random()?))? {
                staged.next_id = staged.next_id.checked_add(1).context("entity ID space exhausted")?;
                staged.item(self.players, state, entity_random)?;
            }
        }
        staged.award(self.players, Vec3::new(position.x, position.y, position.z), experience)?;
        staged.commit(self.server, self.players, first_id)?;
        self.players.player_random.insert(id, random);
        clear()
    }
}
/// `Player.getBaseExperienceReward`. The product overflows for extreme levels,
/// and a negative amount spawns no orb.
fn death_experience(level: i32) -> i32 { level.wrapping_mul(7).min(100) }
/// The table `entities/player` has no pools: a roll only creates its sequence.
fn roll_player_loot(sequences: &mut RandomSequences) { sequences.get("minecraft:entities/player"); }

impl ServerPlayerDeathHost for DeathHost<'_> {
    type Error = anyhow::Error;
    type Source = DamageSource;
    type Component = Component;
    type Team = Visibility;
    type Killer = i32;
    type EntityType = &'static str;
    type ServerLevel = ();
    type Dimension = String;
    type BlockPos = [i32; 3];

    // No game event listener has an owner in the native world.
    fn entity_die_game_event(&mut self) -> Result<()> { Ok(()) }
    fn show_death_messages(&mut self) -> Result<bool> { self.rule("showDeathMessages") }
    fn combat_tracker_death_message(&mut self) -> Result<Component> {
        let state = self.players.player_combat.players.get(&self.id()).context("dead combat state missing")?;
        let victim = self.display_name(self.id()).context("dead player name missing")?;
        let mut entries = Vec::new();
        for entry in state.tracker.entries() {
            entries.push(DeathEntry {
                damage_type: entry.source().facts,
                damage: entry.damage(),
                fall_distance: entry.fall_distance(),
                fall_location: entry.fall_location().copied(),
                attacker: self.attacker(entry.source())?,
            });
        }
        let credit = state.kill_credit().and_then(|killer| self.display_name(killer));
        Ok(death_message(&victim, &entries, credit.as_ref()))
    }
    fn entity_id(&mut self) -> Result<i32> { Ok(self.id()) }
    fn send_combat_kill_with_fallback(&mut self, id: i32, message: &Component) -> Result<()> { self.send_combat_kill(id, message) }
    fn empty_component(&mut self) -> Result<Component> { Ok(Component::literal("")) }
    fn send_combat_kill(&mut self, id: i32, message: &Component) -> Result<()> {
        let message = message.to_network_nbt()?;
        self.send(vec![id], Packet { id: 0x3c, payload: encoded(|w| { w.varint(id).raw(&message); }) });
        Ok(())
    }
    fn team(&mut self) -> Result<Option<Visibility>> {
        Ok(self.players.gameplay.scoreboard.players_team(&self.player.profile.name).map(|team| team.death_message_visibility))
    }
    fn death_message_visibility(&mut self, team: &Visibility) -> Result<DeathMessageVisibility> {
        Ok(match team {
            Visibility::Always => DeathMessageVisibility::Always,
            Visibility::Never => DeathMessageVisibility::Never,
            Visibility::HideForOtherTeams => DeathMessageVisibility::HideForOtherTeams,
            Visibility::HideForOwnTeam => DeathMessageVisibility::HideForOwnTeam,
        })
    }
    fn broadcast_system_message(&mut self, message: &Component, _: bool) -> Result<()> {
        println!("{}", json!({"event":"death_message","component":message.to_json()}));
        self.chat(message, |_| true)
    }
    fn broadcast_system_to_team(&mut self, message: &Component) -> Result<()> {
        let team = self.team_of(&self.player.profile.name);
        self.chat(message, |other| other.entity_id != self.id() && self.team_of(&other.profile.name) == team)
    }
    fn broadcast_system_to_all_except_team(&mut self, message: &Component) -> Result<()> {
        let team = self.team_of(&self.player.profile.name);
        self.chat(message, |other| self.team_of(&other.profile.name) != team)
    }
    fn remove_entities_on_shoulder(&mut self) -> Result<()> { Ok(()) }
    fn forgive_dead_players(&mut self) -> Result<bool> { self.rule("forgiveDeadPlayers") }
    // No neutral mob exists in the native world.
    fn tell_neutral_mobs_that_i_died(&mut self) -> Result<()> { Ok(()) }
    fn is_spectator(&mut self) -> Result<bool> { Ok(self.player.gamemode == 3) }
    fn server_level(&mut self) -> Result<()> { Ok(()) }
    fn drop_all_death_loot(&mut self, _: &(), _: &DamageSource) -> Result<()> {
        if let Err(error) = self.drop_everything() {
            // Nothing left the inventory, so the respawned player keeps it.
            self.players.combat(self.id())?.drops_kept = true;
            eprintln!("{}", json!({"event":"player_death_drops_kept","entity_id":self.id(),"reason":format!("{error:#}")}));
        }
        Ok(())
    }
    fn increment_death_count_objectives(&mut self) -> Result<()> {
        let board = &mut self.players.gameplay.scoreboard;
        let holder = player_holder(board, &self.player.profile.name, self.player.profile.uuid);
        Ok(hooks::player_died(board, &holder)?)
    }
    fn kill_credit(&mut self) -> Result<Option<i32>> {
        let credit = self.players.combat(self.id())?.kill_credit();
        Ok(credit.filter(|killer| self.players.registry.get(*killer).is_some()))
    }
    fn killer_entity_type(&mut self, _: &i32) -> Result<&'static str> { Ok("minecraft:player") }
    fn award_entity_killed_by_stat(&mut self, entity_type: &&'static str) -> Result<()> {
        self.players.award_custom_stat(self.id(), self.player.profile.uuid, "minecraft:killed_by", entity_type, 1);
        Ok(())
    }
    // Player.deathScore is never set.
    fn death_score(&mut self) -> Result<i32> { Ok(0) }
    /// `ServerPlayer.awardKillScore`. A player's death score adds nothing.
    fn killer_award_kill_score(&mut self, killer: &i32, _: i32, _: &DamageSource) -> Result<()> {
        if *killer == self.id() { return Ok(()); }
        let profile = self.players.registry.get(*killer).context("credited killer missing")?.profile.clone();
        let board = &mut self.players.gameplay.scoreboard;
        let holder = player_holder(board, &profile.name, profile.uuid);
        let victim = player_holder(board, &self.player.profile.name, self.player.profile.uuid);
        hooks::player_awarded_kill(board, &holder, &victim, true)?;
        self.players.award_custom_stat(*killer, profile.uuid, "minecraft:custom", "minecraft:player_kills", 1);
        Ok(())
    }
    // Only a wither leaves a rose, and it has no owner here.
    fn create_wither_rose(&mut self, _: &i32) -> Result<()> { Ok(()) }
    fn broadcast_entity_event(&mut self, event: u8) -> Result<()> {
        self.players.broadcast_from(self.id(), entity_event(self.id(), event), &self.server.entity_events)
    }
    fn award_deaths_stat(&mut self) -> Result<()> {
        self.players.award_custom_stat(self.id(), self.player.profile.uuid, "minecraft:custom", "minecraft:deaths", 1);
        Ok(())
    }
    fn reset_stat(&mut self, statistic: ResetStatistic) -> Result<()> {
        let name = match statistic {
            ResetStatistic::TimeSinceDeath => "minecraft:time_since_death",
            ResetStatistic::TimeSinceRest => "minecraft:time_since_rest",
        };
        self.players.gameplay.reset_custom_stat(&self.player.profile, name)
    }
    fn clear_fire(&mut self) -> Result<()> {
        self.players.player_lifecycle.get_mut(&self.player.profile.uuid).context("dead lifecycle missing")?.remaining_fire_ticks = 0;
        if let Some(entry) = self.players.player_motion_runtime.players.get_mut(&self.player.entity_id) {
            entry.motion.physical.remaining_fire_ticks = 0;
        }
        Ok(())
    }
    fn set_ticks_frozen(&mut self, ticks: i32) -> Result<()> {
        if let Some(entry) = self.players.player_motion_runtime.players.get_mut(&self.player.entity_id) {
            entry.motion.physical.ticks_frozen = ticks;
        }
        self.players.registry.set_entity_data(self.id(), 7, MetadataValue::Int(ticks), false)?;
        Ok(())
    }
    fn set_shared_flag_on_fire(&mut self, on_fire: bool) -> Result<()> {
        let player = self.players.registry.get(self.id()).context("dead player missing")?;
        let Some(MetadataValue::Byte(flags)) = player.entity_data.get(0) else { bail!("shared flags missing") };
        let flags = if on_fire { flags | 1 } else { flags & !1 };
        self.players.registry.set_entity_data(self.id(), 0, MetadataValue::Byte(flags), false)?;
        Ok(())
    }
    fn combat_tracker_recheck_status(&mut self) -> Result<()> { self.players.recheck_combat(self.id(), &self.server.entity_events) }
    fn current_dimension(&mut self) -> Result<String> {
        Ok(self.players.player_lifecycle.get(&self.player.profile.uuid).context("dead lifecycle missing")?.dimension.clone())
    }
    fn block_position(&mut self) -> Result<[i32; 3]> {
        let at = self.player.position;
        Ok([at.x, at.y, at.z].map(mc121_rust::entity_state::java_floor))
    }
    fn set_last_death_location(&mut self, dimension: String, position: [i32; 3]) -> Result<()> {
        self.players.player_lifecycle.get_mut(&self.player.profile.uuid).context("dead lifecycle missing")?
            .last_death_location = Some(LastDeathLocation { dimension, position });
        Ok(())
    }
}

struct BodyDecay<'a> {
    id: i32,
    uuid: [u8; 16],
    players: &'a mut LivePlayers,
    events: &'a broadcast::Sender<PlayerEvent>,
}
impl BodyDecay<'_> {
    fn lifecycle(&mut self) -> Result<&mut PlayerLifecycle> {
        self.players.player_lifecycle.get_mut(&self.uuid).context("dead lifecycle missing")
    }
}
impl DeathTickHost for BodyDecay<'_> {
    type Error = anyhow::Error;
    fn death_time(&mut self) -> Result<i32> { Ok(self.lifecycle()?.death_time) }
    fn set_death_time(&mut self, ticks: i32) -> Result<()> { self.lifecycle()?.death_time = ticks; Ok(()) }
    fn level_is_client_side(&mut self) -> Result<bool> { Ok(false) }
    fn is_removed(&mut self) -> Result<bool> { Ok(self.players.combat(self.id)?.removed) }
    fn broadcast_entity_event(&mut self, event: u8) -> Result<()> {
        self.players.broadcast_from(self.id, entity_event(self.id, event), self.events)
    }
    /// The player stays connected, but nobody else sees the entity any more.
    fn remove_killed(&mut self) -> Result<()> {
        self.players.combat(self.id)?.removed = true;
        // Its box stops blocking placement and pressing plates.
        self.players.player_motion_runtime.players.get_mut(&self.id).context("dead body missing")?.motion.physical.removed = true;
        let mut player = self.players.registry.get(self.id).context("dead player missing")?.clone();
        player.removed = true;
        let event = self.players.registry.replace(player)?;
        self.players.publish(event, self.events);
        self.players.with_registered_effects(self.id, self.events, |host| player_effects::on_killed(host));
        let _ = self.events.send(PlayerEvent::LeftLevel { recipient: self.id, packets: Arc::default() });
        Ok(())
    }
}
impl LivePlayers {
    /// The tick of a dead player: no body, only the 20 ticks until it vanishes.
    /// Food, time statistics and the private packets go on until the respawn.
    pub(super) fn tick_dead_player(&mut self, id: i32, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let uuid = self.registry.get(id).context("dead player missing")?.profile.uuid;
        if !self.combat(id)?.removed {
            tick_death(&mut BodyDecay { id, uuid, players: self, events })?;
            self.with_registered_effects(id, events, |host| player_effects::tick_effects(host));
            self.update_equipment_attributes(id);
            self.with_registered_effects(id, events, |host| player_effects::refresh_dirty_attributes(host));
        }
        let ticked = self.tick_native_food_slice(id, events);
        if ticked.is_err() { self.send_player_health(id, events)?; }
        self.finish_native_experience_player_tick(id, events)?;
        ticked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::{entity::PlayerProfile, player_stats::stat_key, world_rules::WorldRules};

    #[tokio::test]
    async fn a_dead_player_keeps_its_time_statistics_and_private_packets() -> Result<()> {
        let capture = fixtures(&Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/configuration.json")).await?;
        let (events, mut sent) = broadcast::channel(64);
        let mut players = LivePlayers::new(LegacyRandomSource::new(1), LegacyRandomSource::new(2),
            WorldContext::new(capture.dimension_facts, WorldRules::default(), WeatherState::default()), 2, true, events.clone());
        let id = 42;
        let position = Position { x: 0.5, y: 64., z: 0.5, yaw: 0., pitch: 0., on_ground: true };
        let mut player = PlayerState::new(id, PlayerProfile::offline("Dead")?, position)?;
        player.gamemode = 0;
        player.entity_data.set(9, MetadataValue::Float(0.), false)?;
        let uuid = player.profile.uuid;
        let mut lifecycle = PlayerLifecycle::new("minecraft:overworld", 0)?;
        lifecycle.experience.total = 5;
        players.player_motion_runtime.register_native(&player, &lifecycle, &Default::default(), Vec3::ZERO, [0.1, 0.2, 0.3])?;
        players.player_food_runtime.register_native(&player, &lifecycle)?;
        players.player_effects.insert(id, Default::default());
        players.registry.register(player)?;
        players.register_runtime_player(id, position, 1, LegacyRandomSource::new(9), uuid)?;
        players.player_lifecycle.insert(uuid, lifecycle);
        players.combat(id)?.removed = true;

        for _ in 0..2 { players.tick_dead_player(id, &events)?; }
        let stats = players.gameplay.stats_mut(uuid)?;
        let ticks = |name: &str| stats.get(stat_key("minecraft:custom", &format!("minecraft:{name}")).unwrap());
        assert_eq!([ticks("play_time"), ticks("total_world_time"), ticks("time_since_rest"), ticks("time_since_death")], [2, 2, 2, 0]);
        let mut packets = Vec::new();
        while let Ok(PlayerEvent::WorldAudience { recipients, packets: batch }) = sent.try_recv() {
            assert_eq!(*recipients, [id]);
            packets.extend(batch.iter().map(|packet| packet.id));
        }
        assert_eq!(packets, [0x5d, 0x5c], "health, then experience, once");
        Ok(())
    }
    #[test]
    fn death_experience_overflows_like_the_original() {
        assert_eq!([0, 3, 14, 15, 1_000].map(death_experience), [0, 21, 98, 100, 100]);
        assert!(death_experience(306_783_379) < 0);
    }
    #[test]
    fn the_empty_player_table_creates_its_sequence_without_a_draw() {
        let mut sequences = RandomSequences::new(42);
        roll_player_loot(&mut sequences);
        assert!(sequences.state("minecraft:entities/player").is_some());
        assert!(!sequences.is_dirty());
    }
}
