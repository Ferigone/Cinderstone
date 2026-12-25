// SPDX-License-Identifier: GPL-2.0-only
//! Main's side of the status effects and attributes of players.
//!
//! `LivePlayers::player_effects` has one owner per connected player. The rules
//! are in the `player_effects` and `player_attributes` libraries; this file
//! gives them the player's health, food, random source, packets and entity data.
use super::main_player_damage::{DamageSource, SourceEntity};
use super::*;
use mc121_rust::{
    combat::attributes::PlayerAttribute,
    effects::mob_effects::*,
    entity_state::EntityPhysicalState,
    main_player_motion::PlayerMotion,
    player_attributes::ReplacedStack,
    player_effects::{self, Effect, EffectDamage, EffectVisuals, PlayerEffectHost, PlayerEffects, GLOWING_FLAG, INVISIBLE_FLAG},
    effects::attribute_instance::Operation,
};

/// The bits of the shared flags that a client's own packets decide: sneaking
/// and sprinting.
const CLIENT_FLAGS: u8 = 0x02 | 0x08;
const EFFECT_FLAGS: u8 = INVISIBLE_FLAG | GLOWING_FLAG;

pub(super) fn merge_client_flags(server: u8, client: u8) -> u8 {
    server & !CLIENT_FLAGS | client & CLIENT_FLAGS
}

/// What an effect did to the body that its caller holds.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct EffectOutcome {
    /// The new velocity of a player that was knocked back.
    pub velocity: Option<Vec3>,
    /// The new invisible and glowing bits.
    pub flags: Option<u8>,
}
impl EffectOutcome {
    pub(super) fn apply(self, body: &mut EntityPhysicalState) {
        if let Some(velocity) = self.velocity {
            body.velocity = velocity;
            body.has_impulse = true;
        }
        if let Some(flags) = self.flags {
            body.shared_flags = body.shared_flags & !EFFECT_FLAGS | flags;
        }
    }
}

pub(super) struct EffectHost<'a> {
    id: i32,
    uuid: [u8; 16],
    players: &'a mut LivePlayers,
    events: &'a broadcast::Sender<PlayerEvent>,
    body: &'a EntityPhysicalState,
    outcome: EffectOutcome,
}

impl PlayerEffectHost for EffectHost<'_> {
    fn effects(&mut self) -> Result<&mut PlayerEffects> {
        self.players.player_effects.get_mut(&self.id).context("player effect owner missing")
    }
    fn entity_id(&self) -> i32 { self.id }
    fn tick_count(&mut self) -> Result<i32> { Ok(self.body.tick_count) }
    fn is_spectator(&mut self) -> Result<bool> {
        Ok(self.players.registry.get(self.id).context("affected player missing")?.gamemode == 3)
    }
    fn health(&mut self) -> Result<f32> { self.players.player_health(self.id).context("player health missing") }
    fn set_health(&mut self, health: f32) -> Result<()> { self.players.set_player_health(self.id, health) }
    fn absorption(&mut self) -> Result<f32> { self.players.player_absorption(self.id) }
    fn set_absorption(&mut self, amount: f32) -> Result<()> { self.players.set_player_absorption(self.id, amount) }
    fn hurt(&mut self, source: EffectDamage, amount: f32) -> Result<()> {
        let source = match source {
            EffectDamage::Magic => DamageSource::new("magic")?,
            EffectDamage::Wither => DamageSource::new("wither")?,
            EffectDamage::OwnIndirectMagic => DamageSource::from_entity(
                "indirect_magic", SourceEntity { id: self.id, player: true, position: self.body.position_vec() })?,
        };
        let pushed = self.outcome.velocity.map(|velocity| {
            let mut body = self.body.clone();
            body.velocity = velocity;
            body
        });
        let outcome = self.players.hurt_player(self.id, source, amount, pushed.as_ref().unwrap_or(self.body), self.events);
        self.outcome.velocity = outcome.velocity.or(self.outcome.velocity);
        Ok(())
    }
    fn exhaust(&mut self, amount: f32) -> Result<()> {
        let lifecycle = self.players.player_lifecycle.get_mut(&self.uuid).context("affected lifecycle missing")?;
        main_player_food::cause_exhaustion(lifecycle, amount);
        Ok(())
    }
    fn eat(&mut self, nutrition: i32, saturation: f32) -> Result<()> {
        let lifecycle = self.players.player_lifecycle.get_mut(&self.uuid).context("affected lifecycle missing")?;
        main_player_food::feed(lifecycle, |food| food.eat(nutrition, saturation));
        Ok(())
    }
    fn send(&mut self, packet: Packet) -> Result<()> {
        let _ = self.events.send(PlayerEvent::WorldAudience { recipients: Arc::new(vec![self.id]), packets: Arc::new(vec![packet]) });
        Ok(())
    }
    fn sound(&mut self, name: &'static str) -> Result<()> {
        self.players.play_player_sound(None, self.body.position_vec(), name, 1., self.events)
    }
    fn random(&mut self) -> Result<&mut LegacyRandomSource> {
        self.players.player_random.get_mut(&self.id).context("affected player RNG missing")
    }
    fn publish(&mut self, visuals: EffectVisuals) -> Result<()> {
        let registry = &mut self.players.registry;
        registry.set_entity_data(self.id, 10, MetadataValue::Particles(visuals.particles), false)?;
        if let Some(ambient) = visuals.ambient {
            registry.set_entity_data(self.id, 11, MetadataValue::Boolean(ambient), false)?;
        }
        let flags = if visuals.invisible { INVISIBLE_FLAG } else { 0 } | if visuals.glowing { GLOWING_FLAG } else { 0 };
        let shown = registry.get(self.id).context("affected player missing")?.metadata.flags;
        registry.set_entity_data(self.id, 0, MetadataValue::Byte(shown & !EFFECT_FLAGS | flags), false)?;
        if let Some(pending) = self.players.pending_metadata.get_mut(&self.id) {
            pending.flags = pending.flags & !EFFECT_FLAGS | flags;
        }
        self.outcome.flags = Some(flags);
        Ok(())
    }
    fn unowned(&mut self, what: &'static str) {
        main_world_interactions::report_once("effect_outcome_unavailable", what);
    }
}

impl LivePlayers {
    pub(super) fn attribute(&self, id: i32, attribute: PlayerAttribute) -> Result<f64> {
        Ok(self.player_effects.get(&id).context("player attribute owner missing")?.attributes.value(attribute))
    }
    pub(super) fn effect_amplifier(&self, id: i32, effect: i32) -> Option<i32> {
        self.player_effects.get(&id)?.amplifier(effect)
    }
    pub(super) fn has_effect(&self, id: i32, effect: i32) -> bool {
        self.effect_amplifier(id, effect).is_some()
    }
    /// `LivingEntity.setHealth`.
    pub(super) fn set_player_health(&mut self, id: i32, health: f32) -> Result<()> {
        let max = self.attribute(id, PlayerAttribute::MaxHealth)? as f32;
        self.registry.set_entity_data(id, 9, MetadataValue::Float(health.clamp(0., max)), false)?;
        Ok(())
    }
    pub(super) fn player_absorption(&self, id: i32) -> Result<f32> {
        match self.registry.get(id).context("absorbing player missing")?.entity_data.get(15) {
            Some(MetadataValue::Float(value)) => Ok(*value),
            _ => bail!("player absorption missing"),
        }
    }
    /// `LivingEntity.setAbsorptionAmount`.
    pub(super) fn set_player_absorption(&mut self, id: i32, amount: f32) -> Result<()> {
        let max = self.attribute(id, PlayerAttribute::MaxAbsorption)? as f32;
        self.registry.set_entity_data(id, 15, MetadataValue::Float(amount.clamp(0., max)), false)?;
        Ok(())
    }

    /// Run one step of the effects against `body`. A failure is logged: an
    /// effect never ends the connection or the level tick.
    pub(super) fn with_effects<T>(&mut self, id: i32, body: &EntityPhysicalState, events: &broadcast::Sender<PlayerEvent>,
        step: impl FnOnce(&mut EffectHost<'_>) -> Result<T>) -> (Option<T>, EffectOutcome) {
        let mut host = EffectHost { id, uuid: body.uuid, players: self, events, body, outcome: EffectOutcome::default() };
        let result = step(&mut host);
        let outcome = host.outcome;
        let result = result.map_err(|error| {
            eprintln!("{}", json!({"event":"player_effect_failed","entity_id":id,"reason":format!("{error:#}")}));
        });
        (result.ok(), outcome)
    }
    /// `with_effects` for a player whose body is not being ticked right now.
    /// `None` without a native body.
    pub(super) fn with_registered_effects<T>(&mut self, id: i32, events: &broadcast::Sender<PlayerEvent>,
        step: impl FnOnce(&mut EffectHost<'_>) -> Result<T>) -> Option<T> {
        let body = self.player_motion_runtime.physical(id)?.clone();
        let (result, outcome) = self.with_effects(id, &body, events, step);
        if let Some(velocity) = outcome.velocity { self.set_player_velocity(id, velocity); }
        if let Some(entry) = self.player_motion_runtime.players.get_mut(&id) { outcome.apply(&mut entry.motion.physical); }
        result
    }

    /// The attribute half of `LivingEntity.detectEquipmentUpdates`, and the end
    /// of the location effects of the replaced stacks.
    pub(super) fn update_equipment_attributes(&mut self, id: i32) -> Vec<ReplacedStack> {
        let changed = (|| {
            let equipment = self.player_equipment(id)?;
            let PlayerEffects { attributes, last_equipment, location, .. } = self.player_effects.get_mut(&id).context("player attribute owner missing")?;
            let changed = attributes.change_equipment(last_equipment, &equipment)?;
            for replaced in changed.iter().filter(|replaced| replaced.old_modifiers > 0) {
                if main_location_effects::soul_speed_level(&replaced.old, replaced.slot)? > 0 {
                    location.stop_soul_speed(attributes);
                }
            }
            Ok(changed)
        })();
        changed.unwrap_or_else(|error: anyhow::Error| {
            main_world_interactions::report_once("equipment_attributes_unavailable", &format!("{error:#}"));
            vec![]
        })
    }
    /// `LivingEntity.setSprinting`: the modifier follows the flag.
    pub(super) fn sync_sprint_modifier(&mut self, id: i32, sprinting: bool) {
        if let Some(effects) = self.player_effects.get_mut(&id) {
            let modifier = sprinting.then_some((f64::from(0.3_f32), Operation::AddMultipliedTotal));
            effects.attributes.set_transient(PlayerAttribute::MovementSpeed, "minecraft:sprinting", modifier);
        }
    }
    /// `ServerPlayer.updatePlayerAttributes`.
    pub(super) fn update_creative_reach(&mut self, id: i32) {
        let creative = self.registry.get(id).is_some_and(|player| player.gamemode == 1);
        if let Some(effects) = self.player_effects.get_mut(&id) {
            for (attribute, name, amount) in [
                (PlayerAttribute::BlockInteractionRange, "minecraft:creative_mode_block_range", 0.5),
                (PlayerAttribute::EntityInteractionRange, "minecraft:creative_mode_entity_range", 2.),
            ] {
                effects.attributes.set_transient(attribute, name, creative.then_some((amount, Operation::AddValue)));
            }
        }
    }
    /// The attribute half of `ServerEntity.sendDirtyEntityData`. `metadata` are
    /// the players whose entity data is sent in this tick.
    pub(super) fn drain_attribute_updates(&mut self, metadata: &BTreeMap<i32, EntityEvent>) -> Result<BTreeMap<i32, EntityEvent>> {
        let mut events = BTreeMap::new();
        for (id, effects) in &mut self.player_effects {
            self.registry.set_block_interaction_range(*id, effects.attributes.value(PlayerAttribute::BlockInteractionRange));
            if !self.motion.get(id).is_some_and(|motion| motion.sends_changes(metadata.contains_key(id))) { continue; }
            let changed = effects.attributes.take_sync();
            if !changed.is_empty() && self.registry.get(*id).is_some() {
                events.insert(*id, self.registry.update_attributes(*id, effects.attributes.syncable(), &changed)?);
            }
        }
        Ok(events)
    }
    /// `PlayerList.sendActivePlayerEffects` of a login.
    pub(super) fn active_effect_packets(&self, id: i32) -> Vec<Packet> {
        self.player_effects.get(&id).into_iter().flat_map(PlayerEffects::iter)
            .map(|effect| player_effects::update_effect_packet(id, effect, false))
            .collect()
    }
}

/// The effects that `PlayerEffects::load` restores from a save.
pub(super) fn load(lifecycle: &PlayerLifecycle) -> Result<PlayerEffects> {
    let mut effects = PlayerEffects::load(&lifecycle.active_effects, &lifecycle.attributes)?;
    // Player.readAdditionalSaveData takes the base speed from the abilities.
    effects.attributes.set_base(PlayerAttribute::MovementSpeed, f64::from(lifecycle.abilities.walking_speed));
    Ok(effects)
}

/// Drink or eat `effects`: `PotionItem.finishUsingItem` for each of them.
pub(super) fn consume(host: &mut EffectHost<'_>, effects: &[Effect]) -> Result<()> {
    for effect in effects {
        if effect_def(*effect.effect()).is_some_and(|def| def.instantaneous) {
            player_effects::apply_instantaneous(host, *effect.effect(), effect.amplifier(), 1.)?;
        } else {
            player_effects::add_effect(host, effect.clone())?;
        }
    }
    Ok(())
}

/// Give the movement and body cores the current attributes and effects.
pub(super) fn apply_effects(motion: &mut PlayerMotion, effects: &PlayerEffects) {
    let value = |attribute| effects.attributes.value(attribute);
    let of = &mut motion.attributes;
    of.step_height = value(PlayerAttribute::StepHeight) as f32;
    of.jump_strength = value(PlayerAttribute::JumpStrength) as f32;
    of.jump_boost_power = effects.amplifier(JUMP_BOOST).map_or(0., |amplifier| 0.1 * (amplifier as f32 + 1.));
    of.movement_efficiency = value(PlayerAttribute::MovementEfficiency) as f32;
    of.gravity = value(PlayerAttribute::Gravity);
    of.safe_fall_distance = value(PlayerAttribute::SafeFallDistance);
    of.fall_damage_multiplier = value(PlayerAttribute::FallDamageMultiplier);
    of.water_movement_efficiency = value(PlayerAttribute::WaterMovementEfficiency) as f32;
    let controls = &mut motion.controls;
    controls.levitation = effects.amplifier(LEVITATION);
    controls.slow_falling = effects.has(SLOW_FALLING);
    controls.dolphins_grace = effects.has(DOLPHINS_GRACE);
    controls.water_breathing = effects.has(WATER_BREATHING) || effects.has(CONDUIT_POWER);
    // LivingEntity.getCurrentSwingDuration over MobEffectUtil.
    controls.extra_swing_ticks = match effects.amplifier(HASTE).max(effects.amplifier(CONDUIT_POWER)) {
        Some(speed) => -(1 + speed),
        None => effects.amplifier(MINING_FATIGUE).map_or(0, |fatigue| (1 + fatigue) * 2),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sneaking_and_sprinting_keep_the_flags_of_effects() {
        assert_eq!(merge_client_flags(INVISIBLE_FLAG | GLOWING_FLAG | 1, 0x02), 0x63);
        assert_eq!(merge_client_flags(INVISIBLE_FLAG | 0x0A, 0), INVISIBLE_FLAG);
        assert_eq!(merge_client_flags(0, 0xFF), 0x0A);
    }

    #[test]
    fn effects_reach_the_movement_core() {
        let position = Position { x: 0., y: 80., z: 0., yaw: 0., pitch: 0., on_ground: true };
        let mut motion = PlayerMotion::new(1, [0; 16], position, Vec3::ZERO, 0).unwrap();
        let saved = |id: i32, amplifier| player_effects::SavedEffect::capture(&Effect::new(id, 100, amplifier)).unwrap();
        let effects = PlayerEffects::load(&[saved(JUMP_BOOST, 1), saved(LEVITATION, 2), saved(MINING_FATIGUE, 0)], &[]).unwrap();
        apply_effects(&mut motion, &effects);
        assert_eq!((motion.attributes.jump_boost_power, motion.controls.levitation), (0.2, Some(2)));
        assert_eq!((motion.controls.extra_swing_ticks, motion.controls.slow_falling), (2, false));
        apply_effects(&mut motion, &PlayerEffects::load(&[saved(HASTE, 1), saved(MINING_FATIGUE, 0)], &[]).unwrap());
        assert_eq!((motion.controls.extra_swing_ticks, motion.controls.levitation), (-2, None));
        assert_eq!(motion.attributes.gravity, 0.08);
    }
}
