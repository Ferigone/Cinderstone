// SPDX-License-Identifier: GPL-2.0-only
//! Player damage: Main's side of `Entity.hurt` for a `ServerPlayer`.
//!
//! The order of the checks and effects belongs to the ported cores
//! (`player_damage`, `living_damage`, `combat::reduction`, `combat::tracker`).
//! This file gives them the player's health, armor, timers and packets.
//!
//! A hit that empties the health only marks the player in
//! `PlayerCombatState::died`. `main_player_death` runs `ServerPlayer.die` at the
//! end of the same locked step, once the world is free for the drops.
//!
//! Missing owner: shields cannot be raised yet, so nothing is blocked.
use super::*;
use mc121_rust::{
    blocks::breaking::harvest::hurt_and_break,
    combat::{
        attributes::PlayerAttribute,
        damage_source::DamageScaling,
        damage_types::{damage_type, DamageTypeFacts},
        enchantment_effects,
        reduction::{self, DamageReductionHost, DamageReductionTag},
        totem::{self, TotemEffectKind, TotemEffectSpec, TotemHand, TotemHost},
        tracker::{CombatTracker, CombatTrackerHost},
    },
    effects::mob_effects::{ABSORPTION, FIRE_RESISTANCE, REGENERATION, RESISTANCE},
    entity_state::EntityPhysicalState,
    living_damage::{self, ActorTag, DamageTag, LivingDamageHost},
    player_damage::{
        self, PlayerActuallyHurtHost, PlayerDamageContext, PlayerDamageStat, PlayerDifficulty, PlayerHurtHost,
        ServerPlayerHurtHost,
    },
    player_effects::{self, Effect},
    player_stats::stat_key,
};

/// `ServerPlayer.spawnInvulnerableTime` after a login or a respawn.
const SPAWN_INVULNERABLE_TICKS: i32 = 60;
/// How long an attacker keeps the kill credit.
const KILL_CREDIT_TICKS: i32 = 100;

/// An entity behind a hit. Players and falling blocks are the only ones here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SourceEntity {
    pub id: i32,
    pub player: bool,
    pub position: Vec3,
}

/// `DamageSource`. The direct and the causing entity are always the same one.
#[derive(Clone, Copy, Debug)]
pub(super) struct DamageSource {
    pub facts: &'static DamageTypeFacts,
    pub entity: Option<SourceEntity>,
}
impl DamageSource {
    /// `name` is the path of a vanilla damage type.
    pub(super) fn new(name: &str) -> Result<Self> {
        let facts = damage_type(&format!("minecraft:{name}")).with_context(|| format!("unknown damage type {name}"))?;
        Ok(Self { facts, entity: None })
    }
    pub(super) fn from_entity(name: &str, entity: SourceEntity) -> Result<Self> {
        Ok(Self { entity: Some(entity), ..Self::new(name)? })
    }
    fn is(&self, tag: &str) -> bool {
        self.facts.is(&format!("minecraft:{tag}"))
    }
}

/// A hit found where the player registry is only partly borrowed.
#[derive(Clone, Copy, Debug)]
pub(super) struct DeferredHit {
    pub victim: i32,
    pub source: DamageSource,
    pub amount: f32,
}

type Tracker = CombatTracker<DamageSource, &'static str>;

/// The combat fields of `LivingEntity`, `Player` and `ServerPlayer` that are
/// neither saved nor sent as entity data.
#[derive(Default)]
pub(super) struct PlayerCombatState {
    spawn_invulnerable: i32,
    invulnerable: i32,
    last_hurt: f32,
    hurt_time: i32,
    hurt_duration: i32,
    /// `Entity.hurtMarked`: the next tracking phase sends the velocity.
    pub hurt_marked: bool,
    ticks: i32,
    pub tracker: Tracker,
    last_hurt_by_player: Option<i32>,
    pub last_hurt_by_player_time: i32,
    last_hurt_by_mob: Option<(i32, i32)>,
    /// The hit that emptied the health, until `ServerPlayer.die` has run.
    pub died: Option<DamageSource>,
    /// `Entity.isRemoved` of a player that has been dead for 20 ticks.
    pub removed: bool,
    /// The drops of this death failed, so the respawn keeps the inventory.
    pub drops_kept: bool,
    /// Respawned, but the chunks around the new position are not loaded yet.
    pub respawning: bool,
}
impl PlayerCombatState {
    pub(super) fn new() -> Self {
        Self { spawn_invulnerable: SPAWN_INVULNERABLE_TICKS, ..Self::default() }
    }
    pub(super) fn respawned() -> Self {
        Self { respawning: true, ..Self::new() }
    }
    /// `LivingEntity.getKillCredit`.
    pub(super) fn kill_credit(&self) -> Option<i32> {
        self.last_hurt_by_player.or(self.last_hurt_by_mob.map(|(id, _)| id))
    }
}

#[derive(Default)]
pub(super) struct PlayerCombatRuntime {
    pub players: BTreeMap<i32, PlayerCombatState>,
    pub hits: Vec<DeferredHit>,
}

/// The result of one hit. `velocity` is the new one of a victim knocked back.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HurtOutcome {
    pub hurt: bool,
    pub velocity: Option<Vec3>,
}

/// Raw IDs of the sound event registry.
pub(super) fn sound(name: &str) -> Result<i32> {
    Ok(match name.strip_prefix("minecraft:entity.").unwrap_or(name) {
        "player.attack.crit" => 1099,
        "player.attack.knockback" => 1100,
        "player.attack.nodamage" => 1101,
        "player.attack.strong" => 1102,
        "player.attack.sweep" => 1103,
        "player.attack.weak" => 1104,
        "player.big_fall" => 1105,
        "player.death" => 1108,
        "player.hurt" => 1109,
        "player.hurt_drown" => 1110,
        "player.hurt_freeze" => 1111,
        "player.hurt_on_fire" => 1112,
        "player.hurt_sweet_berry_bush" => 1113,
        "player.small_fall" => 1115,
        "generic.burn" => 572,
        "item.ominous_bottle.dispose" => 1011,
        "particle.soul_escape" => 1296,
        "item.armor.equip_chain" => 67,
        "item.armor.equip_diamond" => 68,
        "item.armor.equip_elytra" => 69,
        "item.armor.equip_generic" => 70,
        "item.armor.equip_gold" => 71,
        "item.armor.equip_iron" => 72,
        "item.armor.equip_leather" => 73,
        "item.armor.equip_netherite" => 74,
        "item.armor.equip_turtle" => 75,
        "event.mob_effect.bad_omen" => 1608,
        "event.mob_effect.trial_omen" => 1609,
        "event.mob_effect.raid_omen" => 1610,
        "item.mace.smash_air" => 800,
        "item.mace.smash_ground" => 801,
        "item.mace.smash_ground_heavy" => 802,
        "minecraft:enchant.thorns.hit" => 1381,
        _ => bail!("sound {name} is not recorded"),
    })
}

pub(super) fn entity_event(id: i32, event: u8) -> Packet {
    Packet { id: 0x1f, payload: encoded(|w| { w.i32(id).u8(event); }) }
}

pub(super) fn system_chat(message: &mc121_rust::components::text::Component, overlay: bool) -> Result<Packet> {
    let message = message.to_network_nbt()?;
    Ok(Packet { id: 0x6c, payload: encoded(|w| { w.raw(&message).bool(overlay); }) })
}

impl LivePlayers {
    pub(super) fn player_health(&self, id: i32) -> Option<f32> {
        match self.registry.get(id)?.entity_data.get(9) {
            Some(MetadataValue::Float(health)) => Some(*health),
            _ => None,
        }
    }
    /// `LivingEntity.isDeadOrDying`.
    pub(super) fn is_dead(&self, id: i32) -> bool {
        self.player_health(id).is_some_and(|health| health <= 0.)
    }
    pub(super) fn combat(&mut self, id: i32) -> Result<&mut PlayerCombatState> {
        self.player_combat.players.get_mut(&id).context("player combat state missing")
    }
    pub(super) fn player_equipment(&self, id: i32) -> Result<PlayerEquipment> {
        self.containers.get(&id).context("combat inventory missing")?
            .read(|menu| PlayerEquipment::from_inventory(&menu.inventory))?
    }
    /// Everyone who tracks the player (`ServerChunkCache.broadcast`).
    pub(super) fn watchers(&self, actor: &PlayerState) -> Vec<i32> {
        let target = entity_tracking::TrackingTarget {
            entity_id: actor.entity_id,
            position: Vec3::new(actor.position.x, actor.position.y, actor.position.z),
            base_range_blocks: 512,
            indirect_passenger_ranges_chunks: &[],
            broadcast_allowed: !actor.removed,
        };
        let chunk = ((actor.position.x.floor() as i32).div_euclid(16), (actor.position.z.floor() as i32).div_euclid(16));
        self.observers.iter()
            .filter(|(viewer, observer)| **viewer != actor.entity_id
                && self.chunk_transports.get(viewer).is_some_and(|transport| transport.entity_chunk_sent(chunk))
                && entity_tracking::within_tracking_range(**observer, target))
            .map(|(viewer, _)| *viewer)
            .collect()
    }
    /// `ServerChunkCache.broadcastAndSend` for a player.
    pub(super) fn broadcast_from(&self, id: i32, packet: Packet, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let actor = self.registry.get(id).context("broadcasting player missing")?;
        let mut recipients = self.watchers(actor);
        recipients.push(id);
        let _ = events.send(PlayerEvent::WorldAudience { recipients: Arc::new(recipients), packets: Arc::new(vec![packet]) });
        Ok(())
    }
    /// `Level.playSound(except, x, y, z, sound, PLAYERS, 1, pitch)`.
    pub(super) fn play_player_sound(&mut self, except: Option<i32>, at: Vec3, name: &str, pitch: f32,
        events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        self.play_player_sound_at(except, at, name, (1., pitch), events)
    }
    pub(super) fn play_player_sound_at(&mut self, except: Option<i32>, at: Vec3, name: &str, (volume, pitch): (f32, f32),
        events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let seed = self.item_runtime.next_sound_seed()?;
        self.play_seeded_player_sound(except, at, name, (volume, pitch), seed, events)
    }
    pub(super) fn play_seeded_player_sound(&mut self, except: Option<i32>, at: Vec3, name: &str, (volume, pitch): (f32, f32),
        seed: i64, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let id = sound(name)?;
        let payload = encoded(|w| {
            w.varint(id + 1).varint(7)
                .i32((at.x * 8.) as i32).i32((at.y * 8.) as i32).i32((at.z * 8.) as i32)
                .f32(volume).f32(pitch).i64(seed);
        });
        let recipients = self.registry.snapshot().into_iter()
            .filter(|player| Some(player.entity_id) != except
                && Vec3::new(player.position.x, player.position.y, player.position.z).subtract(at).length_squared() < 256.)
            .map(|player| player.entity_id)
            .collect::<Vec<_>>();
        if !recipients.is_empty() {
            let _ = events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(recipients),
                packets: Arc::new(vec![Packet { id: 0x68, payload }]),
            });
        }
        Ok(())
    }
    /// `Player.awardStat`. A statistics owner without support for this world
    /// never undoes the action behind the statistic.
    pub(super) fn award_custom_stat(&mut self, id: i32, uuid: [u8; 16], group: &str, name: &str, amount: i32) {
        let awarded = stat_key(group, name).context("statistic name missing")
            .and_then(|key| self.gameplay.award_player_stat(id, uuid, key, amount));
        if let Err(error) = awarded {
            main_world_interactions::report_once("combat_statistic_unavailable", &format!("{error:#}"));
        }
    }
    /// `ItemStack.hurtAndBreak` on one slot of the inventory menu. The menu
    /// phase of the level tick sends the slot.
    pub(super) fn wear_item(&mut self, id: i32, slot: usize, amount: i32, broken_event: u8,
        events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let player = self.registry.get(id).context("worn player missing")?;
        let (uuid, creative) = (player.profile.uuid, player.gamemode == 1);
        let container = self.containers.get(&id).context("worn inventory missing")?.clone();
        let random = self.item_runtime.world_random_mut();
        let broke = container.transact(|menu| {
            let mut stack = menu.inventory.slot(slot).context("worn slot missing")?.clone();
            let broke = hurt_and_break(&mut stack, amount, creative, random)?;
            menu.set_inventory_slot(slot, stack)?;
            Ok((broke, vec![]))
        })?;
        if let Some(item) = broke {
            self.broadcast_from(id, entity_event(id, broken_event), events)?;
            if let Some(name) = inventory::item_name(item) {
                self.award_custom_stat(id, uuid, "minecraft:broken", &loot_name(name), 1);
            }
        }
        Ok(())
    }

    /// `player.hurt(source, amount)`, with `body` as the current physical
    /// state. An error is logged and the hit ends there: damage never ends the
    /// connection or the level tick.
    pub(super) fn hurt_player(&mut self, id: i32, source: DamageSource, amount: f32, body: &EntityPhysicalState,
        events: &broadcast::Sender<PlayerEvent>) -> HurtOutcome {
        let mut host = HurtHost { id, uuid: body.uuid, players: self, events, body, velocity: body.velocity, pushed: false };
        let hurt = player_damage::server_player_hurt(&mut host, &source, amount).unwrap_or_else(|error| {
            eprintln!("{}", json!({"event":"player_damage_failed","entity_id":id,"source":source.facts.name,"reason":format!("{error:#}")}));
            false
        });
        HurtOutcome { hurt, velocity: host.pushed.then_some(host.velocity) }
    }
    /// `hurt_player` for a player whose body is not being ticked right now.
    pub(super) fn hurt_registered_player(&mut self, id: i32, source: DamageSource, amount: f32,
        events: &broadcast::Sender<PlayerEvent>) -> bool {
        let Some(body) = self.player_motion_runtime.physical(id).cloned() else { return false };
        let outcome = self.hurt_player(id, source, amount, &body, events);
        if let Some(velocity) = outcome.velocity {
            self.set_player_velocity(id, velocity);
        }
        outcome.hurt
    }
    pub(super) fn set_player_velocity(&mut self, id: i32, velocity: Vec3) {
        let Some(entry) = self.player_motion_runtime.players.get_mut(&id) else { return };
        entry.motion.physical.velocity = velocity;
        entry.motion.physical.has_impulse = true;
        if let Some(lifecycle) = self.player_lifecycle.get_mut(&entry.motion.physical.uuid) {
            lifecycle.motion_velocity = Some(velocity);
        }
    }
    /// The end of `ServerEntity.sendChanges`: a player who was hurt and those
    /// who see them get the velocity.
    pub(super) fn publish_hurt_velocities(&mut self, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let hurt = self.player_combat.players.iter_mut()
            .filter_map(|(id, state)| std::mem::take(&mut state.hurt_marked).then_some(*id))
            .collect::<Vec<_>>();
        for id in hurt {
            if let Some(velocity) = self.player_motion_runtime.velocity(id) {
                self.broadcast_from(id, entity::velocity_packet(id, velocity)?, events)?;
            }
        }
        Ok(())
    }
    pub(super) fn apply_deferred_hits(&mut self, events: &broadcast::Sender<PlayerEvent>) {
        for hit in std::mem::take(&mut self.player_combat.hits) {
            self.hurt_registered_player(hit.victim, hit.source, hit.amount, events);
        }
    }

    /// The combat timers of `ServerPlayer.tick` and `LivingEntity.baseTick`.
    pub(super) fn tick_player_combat(&mut self, id: i32, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let credited = self.combat(id)?.last_hurt_by_mob;
        let credit_alive = credited.is_some_and(|(mob, _)| self.player_health(mob).is_some_and(|health| health > 0.));
        let state = self.combat(id)?;
        state.ticks = state.ticks.wrapping_add(1);
        for timer in [&mut state.spawn_invulnerable, &mut state.invulnerable, &mut state.hurt_time] {
            *timer = (*timer - 1).max(0);
        }
        if state.last_hurt_by_player_time > 0 {
            state.last_hurt_by_player_time -= 1;
        } else {
            state.last_hurt_by_player = None;
        }
        if credited.is_some_and(|(_, since)| !credit_alive || state.ticks - since > KILL_CREDIT_TICKS) {
            state.last_hurt_by_mob = None;
        }
        if state.ticks % 20 == 0 {
            self.recheck_combat(id, events)?;
        }
        Ok(())
    }
    /// `CombatTracker.recheckStatus`.
    pub(super) fn recheck_combat(&mut self, id: i32, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        self.with_combat_tracker(id, None, events, |tracker, host| tracker.recheck_status(host))
    }
    fn with_combat_tracker(&mut self, id: i32, body: Option<&EntityPhysicalState>, events: &broadcast::Sender<PlayerEvent>,
        operation: impl FnOnce(&mut Tracker, &mut TrackerHost) -> Result<()>) -> Result<()> {
        let mut host = TrackerHost {
            alive: !self.is_dead(id),
            ticks: self.combat(id)?.ticks,
            in_water: body.is_some_and(|body| body.was_touching_water),
            fall_distance: body.map_or(0., |body| body.fall_distance),
            packets: Vec::new(),
        };
        let mut tracker = std::mem::take(&mut self.combat(id)?.tracker);
        let result = operation(&mut tracker, &mut host);
        self.combat(id)?.tracker = tracker;
        if !host.packets.is_empty() {
            let _ = events.send(PlayerEvent::WorldAudience { recipients: Arc::new(vec![id]), packets: Arc::new(host.packets) });
        }
        result
    }
}

fn loot_name(name: &str) -> String {
    mc121_rust::loot::facts::canonical(name)
}

struct TrackerHost {
    alive: bool,
    ticks: i32,
    in_water: bool,
    fall_distance: f32,
    packets: Vec<Packet>,
}
impl CombatTrackerHost<DamageSource, &'static str> for TrackerHost {
    type Error = anyhow::Error;
    fn actor_is_alive(&mut self) -> Result<bool> { Ok(self.alive) }
    fn actor_tick_count(&mut self) -> Result<i32> { Ok(self.ticks) }
    /// `FallLocation.getCurrentFallLocation`. Players cannot climb here yet.
    fn current_fall_location(&mut self) -> Result<Option<&'static str>> { Ok(self.in_water.then_some("water")) }
    fn fall_distance(&mut self) -> Result<f32> { Ok(self.fall_distance) }
    fn causing_entity_is_living(&mut self, source: &DamageSource) -> Result<bool> {
        Ok(source.entity.is_some_and(|entity| entity.player))
    }
    fn on_enter_combat(&mut self, _: &mut Tracker) -> Result<()> {
        self.packets.push(Packet { id: 0x3b, payload: vec![] });
        Ok(())
    }
    fn on_leave_combat(&mut self, tracker: &mut Tracker) -> Result<()> {
        let duration = tracker.get_combat_duration(self)?;
        self.packets.push(Packet { id: 0x3a, payload: encoded(|w| { w.varint(duration); }) });
        Ok(())
    }
}

struct HurtHost<'a> {
    id: i32,
    uuid: [u8; 16],
    players: &'a mut LivePlayers,
    events: &'a broadcast::Sender<PlayerEvent>,
    body: &'a EntityPhysicalState,
    velocity: Vec3,
    pushed: bool,
}
impl HurtHost<'_> {
    fn state(&mut self) -> Result<&mut PlayerCombatState> { self.players.combat(self.id) }
    fn current_health(&self) -> Result<f32> { self.players.player_health(self.id).context("player health missing") }
    fn send(&self, packet: Packet) {
        let _ = self.events.send(PlayerEvent::WorldAudience { recipients: Arc::new(vec![self.id]), packets: Arc::new(vec![packet]) });
    }
    fn attribute(&self, attribute: PlayerAttribute) -> Result<f64> {
        self.players.attribute(self.id, attribute)
    }
    /// None of these steps moves the player.
    fn effects<T>(&mut self, step: impl FnOnce(&mut main_player_effects::EffectHost<'_>) -> Result<T>) -> Option<T> {
        self.players.with_effects(self.id, self.body, self.events, step).0
    }
    fn stat(&mut self, name: &str, amount: i32) {
        self.players.award_custom_stat(self.id, self.uuid, "minecraft:custom", name, amount);
    }
    /// `LivingEntity.makeSound`: the victim's client plays its own copy.
    fn voice(&mut self, name: &str) -> Result<()> {
        let random = self.players.player_random.get_mut(&self.id).context("hurt player RNG missing")?;
        let pitch = (random.next_f32() - random.next_f32()) * 0.2 + 1.;
        self.players.play_player_sound(Some(self.id), self.body.position_vec(), name, pitch, self.events)
    }
    /// `LivingEntity.doHurtEquipment` over (menu slot, broken event).
    fn wear_armor(&mut self, source: &DamageSource, amount: f32, slots: &[(usize, u8)]) -> Result<()> {
        if amount <= 0. { return Ok(()); }
        let wear = (amount / 4.).max(1.) as i32;
        for &(slot, event) in slots {
            let wears = self.players.containers.get(&self.id).context("armor inventory missing")?.read(|menu| -> Result<bool> {
                let stack = menu.inventory.slot(slot).context("armor slot missing")?;
                let armor = !stack.is_empty() && inventory::item_name(stack.item_id).is_some_and(|name| {
                    ["_helmet", "_chestplate", "_leggings", "_boots"].iter().any(|suffix| name.ends_with(suffix))
                });
                // ItemStack.canBeHurtBy: netherite does not wear from fire.
                Ok(armor && !(source.is("is_fire") && stack.component_value(FIRE_RESISTANT)?.is_some()))
            })??;
            if wears { self.players.wear_item(self.id, slot, wear, event, self.events)?; }
        }
        Ok(())
    }
}
/// `minecraft:fire_resistant` in the data component registry.
const FIRE_RESISTANT: i32 = 21;

impl PlayerDamageContext for HurtHost<'_> {
    type Source = DamageSource;
    type Error = anyhow::Error;
    /// `Player.isInvulnerableTo`: four damage groups have a game rule.
    fn is_invulnerable_to(&mut self, source: &DamageSource) -> Result<bool> {
        if self.players.combat(self.id)?.removed || self.body.removed { return Ok(true); }
        if self.body.invulnerable && !source.is("bypasses_invulnerability") { return Ok(true); }
        if enchantment_effects::immune_to_damage(&self.players.player_equipment(self.id)?, source.facts)? { return Ok(true); }
        for (tag, rule) in [("is_drowning", "drowningDamage"), ("is_fall", "fallDamage"), ("is_fire", "fireDamage"), ("is_freezing", "freezeDamage")] {
            if source.is(tag) { return Ok(!self.players.world_context.rules.boolean(rule).with_context(|| format!("{rule} missing"))?); }
        }
        Ok(false)
    }
}
impl PlayerHurtHost for HurtHost<'_> {
    fn abilities_invulnerable(&mut self) -> Result<bool> {
        Ok(self.players.player_lifecycle.get(&self.uuid).context("hurt lifecycle missing")?.abilities.invulnerable)
    }
    fn source_bypasses_invulnerability(&mut self, source: &DamageSource) -> Result<bool> { Ok(source.is("bypasses_invulnerability")) }
    fn set_no_action_time(&mut self, _: i32) -> Result<()> { Ok(()) }
    fn is_dead_or_dying(&mut self) -> Result<bool> { Ok(self.current_health()? <= 0.) }
    fn is_client_side(&mut self) -> Result<bool> { Ok(false) }
    // No parrot has an owner that could put it on a shoulder.
    fn remove_entities_on_shoulder(&mut self) -> Result<()> { Ok(()) }
    fn source_scales_with_difficulty(&mut self, source: &DamageSource) -> Result<bool> {
        Ok(match source.facts.scaling {
            DamageScaling::Never => false,
            DamageScaling::WhenCausedByLivingNonPlayer => false,
            DamageScaling::Always => true,
        })
    }
    fn difficulty(&mut self) -> Result<PlayerDifficulty> {
        use mc121_rust::survival::Difficulty;
        Ok(match self.players.native_difficulty {
            Difficulty::Peaceful => PlayerDifficulty::Peaceful,
            Difficulty::Easy => PlayerDifficulty::Easy,
            Difficulty::Normal => PlayerDifficulty::Normal,
            Difficulty::Hard => PlayerDifficulty::Hard,
        })
    }
    fn living_hurt(&mut self, source: &DamageSource, amount: f32) -> Result<bool> { living_damage::hurt(self, source, amount) }
}
impl ServerPlayerHurtHost for HurtHost<'_> {
    type Entity = SourceEntity;
    fn is_dedicated_server(&mut self) -> Result<bool> { Ok(true) }
    fn is_pvp_allowed(&mut self) -> Result<bool> { Ok(self.players.game_modes.pvp) }
    fn source_is_fall(&mut self, source: &DamageSource) -> Result<bool> { Ok(source.is("is_fall")) }
    fn spawn_invulnerable_time(&mut self) -> Result<i32> { Ok(self.state()?.spawn_invulnerable) }
    fn source_bypasses_invulnerability(&mut self, source: &DamageSource) -> Result<bool> { Ok(source.is("bypasses_invulnerability")) }
    fn source_causing_entity(&mut self, source: &DamageSource) -> Result<Option<SourceEntity>> { Ok(source.entity) }
    fn entity_is_player(&mut self, entity: &SourceEntity) -> Result<bool> { Ok(entity.player) }
    /// `Player.canHarmPlayer` over the teams of the scoreboard.
    fn can_harm_player(&mut self, attacker: &SourceEntity) -> Result<bool> {
        if !self.players.game_modes.pvp { return Ok(false); }
        let name = |id| self.players.registry.get(id).map(|player| player.profile.name.as_str());
        let board = &self.players.gameplay.scoreboard;
        let (Some(own), Some(other)) = (name(self.id).and_then(|name| board.players_team(name)),
            name(attacker.id).and_then(|name| board.players_team(name))) else { return Ok(true) };
        Ok(own.name != other.name || own.allow_friendly_fire)
    }
    fn entity_is_abstract_arrow(&mut self, _: &SourceEntity) -> Result<bool> { Ok(false) }
    fn arrow_owner(&mut self, _: &SourceEntity) -> Result<Option<SourceEntity>> { Ok(None) }
    fn player_hurt(&mut self, source: &DamageSource, amount: f32) -> Result<bool> { player_damage::hurt(self, source, amount) }
}
impl PlayerActuallyHurtHost for HurtHost<'_> {
    fn damage_after_armor_absorb(&mut self, source: &DamageSource, amount: f32) -> Result<f32> {
        reduction::get_damage_after_armor_absorb(source, amount, self)
    }
    fn damage_after_magic_absorb(&mut self, source: &DamageSource, amount: f32) -> Result<f32> {
        reduction::get_damage_after_magic_absorb(source, amount, self)
    }
    fn absorption_amount(&mut self) -> Result<f32> { self.players.player_absorption(self.id) }
    fn set_absorption_amount(&mut self, amount: f32) -> Result<()> { self.players.set_player_absorption(self.id, amount) }
    fn award_stat(&mut self, stat: PlayerDamageStat, amount: i32) -> Result<()> {
        self.stat(match stat {
            PlayerDamageStat::DamageAbsorbed => "minecraft:damage_absorbed",
            PlayerDamageStat::DamageTaken => "minecraft:damage_taken",
        }, amount);
        Ok(())
    }
    fn source_food_exhaustion(&mut self, source: &DamageSource) -> Result<f32> { Ok(source.facts.exhaustion) }
    fn cause_food_exhaustion(&mut self, amount: f32) -> Result<()> {
        let lifecycle = self.players.player_lifecycle.get_mut(&self.uuid).context("hurt lifecycle missing")?;
        main_player_food::cause_exhaustion(lifecycle, amount);
        Ok(())
    }
    fn combat_tracker_record_damage(&mut self, source: &DamageSource, amount: f32) -> Result<()> {
        self.players.with_combat_tracker(self.id, Some(self.body), self.events,
            |tracker, host| tracker.record_damage(source, amount, host))
    }
    fn health(&mut self) -> Result<f32> { self.current_health() }
    fn set_health(&mut self, amount: f32) -> Result<()> { self.players.set_player_health(self.id, amount) }
    // No game event listener has an owner in the native world.
    fn entity_damage_game_event(&mut self) -> Result<()> { Ok(()) }
}
impl DamageReductionHost<DamageSource> for HurtHost<'_> {
    type Error = anyhow::Error;
    type Weapon = ItemStack;
    fn source_is(&mut self, source: &DamageSource, tag: DamageReductionTag) -> Result<bool> {
        Ok(source.is(match tag {
            DamageReductionTag::BypassesArmor => "bypasses_armor",
            DamageReductionTag::BypassesEffects => "bypasses_effects",
            DamageReductionTag::BypassesResistance => "bypasses_resistance",
            DamageReductionTag::BypassesEnchantments => "bypasses_enchantments",
        }))
    }
    fn hurt_armor(&mut self, source: &DamageSource, damage: f32) -> Result<()> {
        self.wear_armor(source, damage, &[(8, 52), (7, 51), (6, 50), (5, 49)])
    }
    fn armor_value(&mut self) -> Result<i32> { Ok(self.attribute(PlayerAttribute::Armor)?.floor() as i32) }
    fn armor_toughness_attribute(&mut self) -> Result<f64> { self.attribute(PlayerAttribute::ArmorToughness) }
    fn source_weapon_item(&mut self, source: &DamageSource) -> Result<Option<ItemStack>> {
        let Some(attacker) = source.entity.filter(|entity| entity.player) else { return Ok(None) };
        let Some(container) = self.players.containers.get(&attacker.id) else { return Ok(None) };
        Ok(Some(container.read(|menu| menu.inventory.selected_stack(0).cloned())??))
    }
    fn is_server_level(&mut self) -> Result<bool> { Ok(true) }
    fn modify_armor_effectiveness(&mut self, _: &DamageSource, weapon: &ItemStack, effectiveness: f32) -> Result<f32> {
        enchantment_effects::armor_effectiveness(weapon, effectiveness)
    }
    fn has_resistance_effect(&mut self) -> Result<bool> { Ok(self.players.has_effect(self.id, RESISTANCE)) }
    fn resistance_amplifier(&mut self) -> Result<i32> {
        self.players.effect_amplifier(self.id, RESISTANCE).context("no resistance effect is active")
    }
    fn victim_is_server_player(&mut self) -> Result<bool> { Ok(true) }
    fn causing_entity_is_server_player(&mut self, source: &DamageSource) -> Result<bool> {
        Ok(source.entity.is_some_and(|entity| entity.player))
    }
    fn award_damage_resisted(&mut self, amount: i32) -> Result<()> {
        self.stat("minecraft:damage_resisted", amount);
        Ok(())
    }
    fn award_damage_dealt_resisted(&mut self, source: &DamageSource, amount: i32) -> Result<()> {
        if let Some(uuid) = source.entity.and_then(|entity| Some(self.players.registry.get(entity.id)?.profile.uuid)) {
            let id = source.entity.expect("checked attacker").id;
            self.players.award_custom_stat(id, uuid, "minecraft:custom", "minecraft:damage_dealt_resisted", amount);
        }
        Ok(())
    }
    fn enchantment_damage_protection(&mut self, source: &DamageSource) -> Result<f32> {
        enchantment_effects::damage_protection(&self.players.player_equipment(self.id)?, source.facts)
    }
}
impl LivingDamageHost for HurtHost<'_> {
    type Error = anyhow::Error;
    type Source = DamageSource;
    type Entity = SourceEntity;
    fn is_invulnerable_to(&mut self, source: &DamageSource) -> Result<bool> { PlayerDamageContext::is_invulnerable_to(self, source) }
    fn is_client_side(&mut self) -> Result<bool> { Ok(false) }
    fn is_dead_or_dying(&mut self) -> Result<bool> { Ok(self.current_health()? <= 0.) }
    fn source_has_tag(&mut self, source: &DamageSource, tag: DamageTag) -> Result<bool> {
        Ok(source.is(match tag {
            DamageTag::IsFire => "is_fire",
            DamageTag::IsProjectile => "is_projectile",
            DamageTag::IsFreezing => "is_freezing",
            DamageTag::DamagesHelmet => "damages_helmet",
            DamageTag::BypassesCooldown => "bypasses_cooldown",
            DamageTag::NoAnger => "no_anger",
            DamageTag::NoImpact => "no_impact",
            DamageTag::NoKnockback => "no_knockback",
        }))
    }
    fn has_fire_resistance(&mut self) -> Result<bool> { Ok(self.players.has_effect(self.id, FIRE_RESISTANCE)) }
    fn is_sleeping(&mut self) -> Result<bool> { Ok(self.body.pose == 2) }
    fn stop_sleeping(&mut self) -> Result<()> { bail!("sleeping players have no owner") }
    fn set_no_action_time(&mut self, _: i32) -> Result<()> { Ok(()) }
    fn is_damage_source_blocked(&mut self, _: &DamageSource) -> Result<bool> { Ok(false) }
    fn hurt_currently_used_shield(&mut self, _: f32) -> Result<()> { bail!("no shield is raised") }
    fn source_direct_entity(&mut self, source: &DamageSource) -> Result<Option<SourceEntity>> { Ok(source.entity) }
    fn entity_is_living(&mut self, entity: &SourceEntity) -> Result<bool> { Ok(entity.player) }
    fn block_using_shield(&mut self, _: &SourceEntity) -> Result<()> { bail!("no shield is raised") }
    fn actor_has_tag(&mut self, _: ActorTag) -> Result<bool> { Ok(false) }
    fn head_item_is_empty(&mut self) -> Result<bool> {
        Ok(self.players.containers.get(&self.id).context("helmet inventory missing")?
            .read(|menu| menu.inventory.slot(5).map_or(true, |stack| stack.is_empty()))?)
    }
    fn hurt_helmet(&mut self, source: &DamageSource, amount: f32) -> Result<()> { self.wear_armor(source, amount, &[(5, 49)]) }
    // WalkAnimationState is only read by the client.
    fn set_walk_animation_speed(&mut self, _: f32) -> Result<()> { Ok(()) }
    fn invulnerable_time(&mut self) -> Result<i32> { Ok(self.state()?.invulnerable) }
    fn set_invulnerable_time(&mut self, ticks: i32) -> Result<()> { self.state()?.invulnerable = ticks; Ok(()) }
    fn last_hurt(&mut self) -> Result<f32> { Ok(self.state()?.last_hurt) }
    fn set_last_hurt(&mut self, amount: f32) -> Result<()> { self.state()?.last_hurt = amount; Ok(()) }
    fn actually_hurt(&mut self, source: &DamageSource, amount: f32) -> Result<()> { player_damage::actually_hurt(self, source, amount) }
    fn set_hurt_duration(&mut self, ticks: i32) -> Result<()> { self.state()?.hurt_duration = ticks; Ok(()) }
    fn hurt_duration(&mut self) -> Result<i32> { Ok(self.state()?.hurt_duration) }
    fn set_hurt_time(&mut self, ticks: i32) -> Result<()> { self.state()?.hurt_time = ticks; Ok(()) }
    fn source_causing_entity(&mut self, source: &DamageSource) -> Result<Option<SourceEntity>> { Ok(source.entity) }
    fn source_is_wind_charge(&mut self, _: &DamageSource) -> Result<bool> { Ok(false) }
    fn set_last_hurt_by_mob(&mut self, entity: &SourceEntity) -> Result<()> {
        let state = self.state()?;
        state.last_hurt_by_mob = Some((entity.id, state.ticks));
        Ok(())
    }
    fn entity_is_player(&mut self, entity: &SourceEntity) -> Result<bool> { Ok(entity.player) }
    fn entity_is_wolf(&mut self, _: &SourceEntity) -> Result<bool> { Ok(false) }
    fn wolf_is_tame(&mut self, _: &SourceEntity) -> Result<bool> { Ok(false) }
    fn wolf_owner(&mut self, _: &SourceEntity) -> Result<Option<SourceEntity>> { Ok(None) }
    fn set_last_hurt_by_player_time(&mut self, ticks: i32) -> Result<()> { self.state()?.last_hurt_by_player_time = ticks; Ok(()) }
    fn set_last_hurt_by_player(&mut self, player: Option<&SourceEntity>) -> Result<()> {
        self.state()?.last_hurt_by_player = player.map(|player| player.id);
        Ok(())
    }
    fn broadcast_entity_event(&mut self, event: u8) -> Result<()> {
        self.players.broadcast_from(self.id, entity_event(self.id, event), self.events)
    }
    fn broadcast_damage_event(&mut self, source: &DamageSource) -> Result<()> {
        // A position is only sent for a source without entities.
        let entity = source.entity.map_or(0, |entity| entity.id + 1);
        let payload = encoded(|w| { w.varint(self.id).varint(source.facts.network_id).varint(entity).varint(entity).bool(false); });
        self.players.broadcast_from(self.id, Packet { id: 0x1a, payload }, self.events)
    }
    fn mark_hurt(&mut self) -> Result<()> { self.state()?.hurt_marked = true; Ok(()) }
    fn entity_is_projectile(&mut self, _: &SourceEntity) -> Result<bool> { Ok(false) }
    fn projectile_horizontal_hurt_direction(&mut self, _: &SourceEntity, _: &DamageSource) -> Result<(f64, f64)> { bail!("no projectile hit") }
    fn source_position(&mut self, source: &DamageSource) -> Result<Option<[f64; 3]>> {
        Ok(source.entity.map(|entity| [entity.position.x, entity.position.y, entity.position.z]))
    }
    fn source_position_required(&mut self, source: &DamageSource) -> Result<[f64; 3]> {
        LivingDamageHost::source_position(self, source)?.context("damage source has no position")
    }
    fn actor_x(&mut self) -> Result<f64> { Ok(self.body.position.x) }
    fn actor_z(&mut self) -> Result<f64> { Ok(self.body.position.z) }
    fn knockback(&mut self, strength: f64, x: f64, z: f64) -> Result<()> {
        let resistance = self.attribute(PlayerAttribute::KnockbackResistance)?;
        let math = self.players.math_random.as_ref().context("Math.random owner missing")?;
        if let Some(velocity) = knockback(self.velocity, self.body.on_ground(), resistance, strength, x, z, || math.next_f64())? {
            self.velocity = velocity;
            self.pushed = true;
        }
        Ok(())
    }
    /// `ServerPlayer.indicateDamage`.
    fn indicate_damage(&mut self, x: f64, z: f64) -> Result<()> {
        let direction = (z.atan2(x) * f64::from(180_f32 / std::f32::consts::PI) - f64::from(self.body.position.yaw)) as f32;
        self.send(Packet { id: 0x24, payload: encoded(|w| { w.varint(self.id).f32(direction); }) });
        Ok(())
    }
    fn check_totem_death_protection(&mut self, source: &DamageSource) -> Result<bool> { totem::check_totem_death_protection(source, self) }
    fn play_death_sound(&mut self) -> Result<()> { self.voice("player.death") }
    fn die(&mut self, source: &DamageSource) -> Result<()> { self.state()?.died = Some(*source); Ok(()) }
    fn play_hurt_sound(&mut self, source: &DamageSource) -> Result<()> { self.voice(source.facts.hurt_sound()) }
    // lastDamageSource and its stamp have no reader here.
    fn set_last_damage_source(&mut self, _: &DamageSource) -> Result<()> { Ok(()) }
    fn level_game_time(&mut self) -> Result<i64> { Ok(0) }
    fn set_last_damage_stamp(&mut self, _: i64) -> Result<()> { Ok(()) }
    fn active_effects_on_mob_hurt(&mut self, _: &DamageSource, _: f32) -> Result<()> {
        self.effects(|host| player_effects::on_mob_hurt(host));
        Ok(())
    }
    fn actor_is_server_player(&mut self) -> Result<bool> { Ok(true) }
    // Only the recipe advancements are loaded; none listens to damage.
    fn entity_hurt_player_criterion(&mut self, _: &DamageSource, _: f32, _: f32, _: bool) -> Result<()> { Ok(()) }
    fn award_damage_blocked_by_shield(&mut self, _: i32) -> Result<()> { Ok(()) }
    fn entity_is_server_player(&mut self, entity: &SourceEntity) -> Result<bool> { Ok(entity.player) }
    fn player_hurt_entity_criterion(&mut self, _: &SourceEntity, _: &DamageSource, _: f32, _: f32, _: bool) -> Result<()> { Ok(()) }
}
impl TotemHost<DamageSource> for HurtHost<'_> {
    type Error = anyhow::Error;
    type HandStack = i32;
    type CopiedStack = ();
    fn source_bypasses_invulnerability(&mut self, source: &DamageSource) -> Result<bool> { Ok(source.is("bypasses_invulnerability")) }
    fn item_in_hand(&mut self, hand: TotemHand) -> Result<i32> { Ok(match hand { TotemHand::MainHand => 0, TotemHand::OffHand => 1 }) }
    fn stack_is_totem(&mut self, hand: &i32) -> Result<bool> {
        self.players.containers.get(&self.id).context("totem inventory missing")?.read(|menu| {
            let stack = menu.inventory.selected_stack(*hand)?;
            Ok(!stack.is_empty() && inventory::item_name(stack.item_id) == Some("totem_of_undying"))
        })?
    }
    fn copy_stack(&mut self, _: &i32) -> Result<()> { Ok(()) }
    fn shrink_stack(&mut self, hand: &i32, amount: i32) -> Result<()> {
        self.players.containers.get(&self.id).context("totem inventory missing")?.transact(|menu| {
            menu.use_up_hand_item(*hand, amount, ItemStack::empty())?;
            Ok(((), vec![]))
        })
    }
    fn victim_is_server_player(&mut self) -> Result<bool> { Ok(true) }
    fn award_totem_used_stat(&mut self) -> Result<()> {
        self.players.award_custom_stat(self.id, self.uuid, "minecraft:used", "minecraft:totem_of_undying", 1);
        Ok(())
    }
    fn used_totem_criterion(&mut self, _: &()) -> Result<()> { Ok(()) }
    fn item_interact_finish(&mut self) -> Result<()> { Ok(()) }
    fn set_health(&mut self, health: f32) -> Result<()> { PlayerActuallyHurtHost::set_health(self, health) }
    fn remove_all_effects(&mut self) -> Result<bool> { Ok(self.effects(|host| player_effects::remove_all_effects(host)).unwrap_or(false)) }
    fn add_effect(&mut self, effect: TotemEffectSpec) -> Result<bool> {
        let id = match effect.kind {
            TotemEffectKind::Regeneration => REGENERATION,
            TotemEffectKind::Absorption => ABSORPTION,
            TotemEffectKind::FireResistance => FIRE_RESISTANCE,
        };
        let effect = Effect::with_flags(id, effect.duration, effect.amplifier, effect.ambient, effect.visible, effect.show_icon);
        Ok(self.effects(|host| player_effects::add_effect(host, effect)).unwrap_or(false))
    }
    fn broadcast_entity_event(&mut self, event: u8) -> Result<()> { LivingDamageHost::broadcast_entity_event(self, event) }
}

/// `LivingEntity.knockback`: the new velocity, if there is one.
pub(super) fn knockback(velocity: Vec3, on_ground: bool, resistance: f64, strength: f64, mut x: f64, mut z: f64,
    mut math_random: impl FnMut() -> Result<f64>) -> Result<Option<Vec3>> {
    let strength = strength * (1. - resistance);
    if strength <= 0. { return Ok(None); }
    while x * x + z * z < f64::from(1.0E-5_f32) {
        x = (math_random()? - math_random()?) * 0.01;
        z = (math_random()? - math_random()?) * 0.01;
    }
    let length = (x * x + z * z).sqrt();
    let push = if length < 1.0E-4 { Vec3::ZERO } else { Vec3::new(x / length * strength, 0., z / length * strength) };
    Ok(Some(Vec3::new(
        velocity.x / 2. - push.x,
        if on_ground { (velocity.y / 2. + strength).min(0.4) } else { velocity.y },
        velocity.z / 2. - push.z,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_match_the_captured_registry() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../fixtures/datapack-vanilla-registries-1.21.json")).unwrap();
        let names = fixture["known"]["sound_event"].as_array().unwrap();
        for name in ["player.attack.crit", "player.attack.knockback", "player.attack.nodamage", "player.attack.strong",
            "player.attack.sweep", "player.attack.weak", "player.big_fall", "player.death", "player.hurt", "player.hurt_drown",
            "player.hurt_freeze", "player.hurt_on_fire", "player.hurt_sweet_berry_bush", "player.small_fall", "generic.burn"] {
            assert_eq!(names[sound(name).unwrap() as usize], format!("minecraft:entity.{name}"));
        }
        for name in ["item.ominous_bottle.dispose", "event.mob_effect.bad_omen", "event.mob_effect.trial_omen", "event.mob_effect.raid_omen", "particle.soul_escape",
            "item.mace.smash_air", "item.mace.smash_ground", "item.mace.smash_ground_heavy",
            "item.armor.equip_chain", "item.armor.equip_diamond", "item.armor.equip_elytra", "item.armor.equip_generic", "item.armor.equip_gold",
            "item.armor.equip_iron", "item.armor.equip_leather", "item.armor.equip_netherite", "item.armor.equip_turtle"] {
            assert_eq!(names[sound(name).unwrap() as usize], format!("minecraft:{name}"));
        }
        for source in ["fall", "drown", "lava", "freeze", "sweet_berry_bush", "thorns"] {
            let name = DamageSource::new(source).unwrap().facts.hurt_sound();
            assert_eq!(names[sound(name).unwrap() as usize], name);
        }
    }
    #[test]
    fn knockback_pushes_away_and_lifts_only_from_the_ground() {
        let push = |ground, resistance| knockback(Vec3::new(0.2, -0.1, 0.), ground, resistance, 0.4, 1., 0., || bail!("unused")).unwrap();
        let near = |a: Vec3, b: Vec3| assert!(a.subtract(b).length_squared() < 1e-20, "{a:?}");
        near(push(true, 0.).unwrap(), Vec3::new(0.1 - 0.4, 0.35, 0.));
        near(push(false, 0.).unwrap(), Vec3::new(0.1 - 0.4, -0.1, 0.));
        assert!(push(true, 1.).is_none());
    }
}
