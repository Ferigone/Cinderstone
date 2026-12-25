// SPDX-License-Identifier: GPL-2.0-only
//! The status effects of a player: `LivingEntity`'s effect methods with the
//! callbacks of `ServerPlayer`, and what each effect does on the server.
//!
//! Java keeps the effects in a map ordered by identity hashes, which differ
//! between runs. Here they are ordered by registry ID.
//!
//! The omens, and the mobs, cobwebs and gusts that some effects create, have
//! no owner yet. Those effects still show, count down and are saved.

use crate::combat::{attributes::PlayerAttribute, location_effects::LocationEffects};
use crate::effects::{mob_effects::*, EffectInstance, EffectTickHost};
use crate::equipment::PlayerEquipment;
use crate::metadata::Particle;
use crate::player_attributes::{PlayerAttributes, SavedAttribute};
use crate::protocol::{Packet, Writer};
use crate::random::LegacyRandomSource;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Effect = EffectInstance<i32>;

/// Bits of the shared entity flags.
pub const INVISIBLE_FLAG: u8 = 0x20;
pub const GLOWING_FLAG: u8 = 0x40;

/// `MobEffectInstance.save`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedEffect {
    pub id: String,
    pub amplifier: i32,
    pub duration: i32,
    pub ambient: bool,
    pub show_particles: bool,
    pub show_icon: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_effect: Option<Box<SavedEffect>>,
}

/// A save keeps this many levels. Commands can stack up to 256, but the readers
/// are recursive; only the weakest effects at the end of a chain are lost.
pub(crate) const MAX_HIDDEN_DEPTH: usize = 64;

impl SavedEffect {
    pub fn capture(effect: &Effect) -> Option<Self> {
        Self::capture_levels(effect, MAX_HIDDEN_DEPTH)
    }

    fn capture_levels(effect: &Effect, levels: usize) -> Option<Self> {
        if levels == 0 {
            return None;
        }
        Some(Self {
            id: effect_key(*effect.effect())?,
            amplifier: effect.amplifier(),
            duration: effect.duration(),
            ambient: effect.is_ambient(),
            show_particles: effect.is_visible(),
            show_icon: effect.show_icon(),
            hidden_effect: effect.hidden_effect().and_then(|hidden| Self::capture_levels(hidden, levels - 1)).map(Box::new),
        })
    }

    pub fn validate(&self) -> Result<()> {
        let (mut next, mut depth) = (Some(self), 0);
        while let Some(effect) = next {
            depth += 1;
            ensure!(depth <= MAX_HIDDEN_DEPTH, "too many hidden effects");
            ensure!(effect_id(&effect.id).is_some(), "unknown saved effect {}", effect.id);
            ensure!((0..=255).contains(&effect.amplifier), "saved effect amplifier out of range");
            next = effect.hidden_effect.as_deref();
        }
        Ok(())
    }

    pub fn instance(&self) -> Option<Effect> {
        let hidden = self.hidden_effect.as_ref().and_then(|hidden| hidden.instance());
        Some(EffectInstance::with_hidden(
            effect_id(&self.id)?,
            self.duration,
            self.amplifier,
            self.ambient,
            self.show_particles,
            self.show_icon,
            hidden.map(Box::new),
        ))
    }
}

/// What `updateInvisibilityStatus` and `updateGlowingStatus` publish. `None`
/// leaves the entity data alone.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectVisuals {
    pub particles: Vec<Particle>,
    pub ambient: Option<bool>,
    pub invisible: bool,
    pub glowing: bool,
}

/// Who an effect hurts through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectDamage {
    Magic,
    /// `indirectMagic(player, player)` of a potion that the player drank.
    OwnIndirectMagic,
    Wither,
}

pub struct PlayerEffects {
    active: BTreeMap<i32, Effect>,
    pub attributes: PlayerAttributes,
    /// `HashMap.modCount`: a change ends a running tick loop, as in Java.
    mod_count: u64,
    dirty: bool,
    /// (invisible, ambient, visible particles) of the last publication.
    published: (bool, bool, usize),
    pub last_equipment: PlayerEquipment,
    pub location: LocationEffects,
}

impl Default for PlayerEffects {
    fn default() -> Self {
        Self {
            active: BTreeMap::new(),
            attributes: PlayerAttributes::default(),
            mod_count: 0,
            dirty: true,
            published: (false, false, 0),
            last_equipment: PlayerEquipment::default(),
            location: LocationEffects::default(),
        }
    }
}

impl PlayerEffects {
    pub fn load(effects: &[SavedEffect], attributes: &[SavedAttribute]) -> Result<Self> {
        let mut state = Self { attributes: PlayerAttributes::load(attributes)?, ..Self::default() };
        for effect in effects {
            effect.validate()?;
            let effect = effect.instance().context("unknown saved effect")?;
            state.active.insert(*effect.effect(), effect);
        }
        Ok(state)
    }

    pub fn respawned(&self) -> Self {
        Self { attributes: self.attributes.respawned(), ..Self::default() }
    }

    pub fn get(&self, id: i32) -> Option<&Effect> {
        self.active.get(&id)
    }

    pub fn has(&self, id: i32) -> bool {
        self.active.contains_key(&id)
    }

    pub fn amplifier(&self, id: i32) -> Option<i32> {
        self.active.get(&id).map(EffectInstance::amplifier)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Effect> {
        self.active.values()
    }

    pub fn save(&self) -> Vec<SavedEffect> {
        self.active.values().filter_map(SavedEffect::capture).collect()
    }

    /// `activeEffects.clear()` of a removed player: nobody is told.
    pub fn clear_silently(&mut self) {
        self.active.clear();
        self.mod_count += 1;
    }

    fn put_modifiers(&mut self, effect: &Effect) {
        let Some(def) = effect_def(*effect.effect()) else { return };
        if let Some((attribute, amount, operation)) = def.modifier {
            let id = format!("minecraft:effect.{}", def.name);
            let amount = amount * f64::from(effect.amplifier() + 1);
            self.attributes.put(attribute, &id, amount, operation, true);
        }
    }

    fn remove_modifiers(&mut self, effect: i32) {
        let Some(def) = effect_def(effect) else { return };
        if let Some((attribute, ..)) = def.modifier {
            self.attributes.remove(attribute, &format!("minecraft:effect.{}", def.name));
        }
    }

    /// `ServerPlayer.updateInvisibilityStatus` and `updateGlowingStatus`.
    fn visuals(&self, spectator: bool) -> Result<EffectVisuals> {
        let glowing = self.has(GLOWING);
        if spectator || self.active.is_empty() {
            let invisible = spectator;
            return Ok(EffectVisuals { particles: vec![], ambient: None, invisible, glowing });
        }
        let mut particles = Vec::new();
        for effect in self.iter().filter(|effect| effect.is_visible()) {
            particles.extend(effect_particle(effect)?);
        }
        Ok(EffectVisuals {
            particles,
            ambient: Some(self.iter().all(|effect| !effect.is_visible() || effect.is_ambient())),
            invisible: self.has(INVISIBILITY),
            glowing,
        })
    }
}

/// The player behind the effects. `set_health` and `set_absorption` clamp to
/// the player's attributes.
pub trait PlayerEffectHost {
    fn effects(&mut self) -> Result<&mut PlayerEffects>;
    fn entity_id(&self) -> i32;
    fn tick_count(&mut self) -> Result<i32>;
    fn is_spectator(&mut self) -> Result<bool>;
    fn health(&mut self) -> Result<f32>;
    fn set_health(&mut self, health: f32) -> Result<()>;
    fn absorption(&mut self) -> Result<f32>;
    fn set_absorption(&mut self, amount: f32) -> Result<()>;
    fn hurt(&mut self, source: EffectDamage, amount: f32) -> Result<()>;
    fn exhaust(&mut self, amount: f32) -> Result<()>;
    fn eat(&mut self, nutrition: i32, saturation: f32) -> Result<()>;
    /// To the player itself.
    fn send(&mut self, packet: Packet) -> Result<()>;
    /// The sound of a new omen, for everybody near.
    fn sound(&mut self, name: &'static str) -> Result<()>;
    fn random(&mut self) -> Result<&mut LegacyRandomSource>;
    fn publish(&mut self, visuals: EffectVisuals) -> Result<()>;
    /// An outcome that nothing here can carry out.
    fn unowned(&mut self, what: &'static str);
}

/// `ClientboundUpdateMobEffectPacket`.
pub fn update_effect_packet(entity_id: i32, effect: &Effect, blend: bool) -> Packet {
    let flags = u8::from(effect.is_ambient())
        | u8::from(effect.is_visible()) << 1
        | u8::from(effect.show_icon()) << 2
        | u8::from(blend) << 3;
    let mut writer = Writer::new();
    writer
        .varint(entity_id)
        .varint(*effect.effect())
        .varint(effect.amplifier())
        .varint(effect.duration())
        .u8(flags);
    Packet { id: 0x76, payload: writer.into_inner() }
}

/// `ClientboundRemoveMobEffectPacket`.
pub fn remove_effect_packet(entity_id: i32, effect: i32) -> Packet {
    let mut writer = Writer::new();
    writer.varint(entity_id).varint(effect);
    Packet { id: 0x43, payload: writer.into_inner() }
}

/// `LivingEntity.addEffect`. The result says whether anything changed.
pub fn add_effect<H: PlayerEffectHost>(host: &mut H, effect: Effect) -> Result<bool> {
    let id = *effect.effect();
    ensure!(effect_def(id).is_some(), "unknown effect {id}");
    let entity = host.entity_id();
    let state = host.effects()?;
    let mut changed = false;
    if let Some(existing) = state.active.get_mut(&id) {
        if existing.update(&effect, |_, _| ()) {
            let existing = existing.clone();
            effect_updated(host, &existing)?;
            changed = true;
        }
    } else {
        state.active.insert(id, effect.clone());
        state.mod_count += 1;
        state.dirty = true;
        state.put_modifiers(&effect);
        host.send(update_effect_packet(entity, &effect, true))?;
        changed = true;
        match id {
            BAD_OMEN => host.sound("event.mob_effect.bad_omen")?,
            TRIAL_OMEN => host.sound("event.mob_effect.trial_omen")?,
            RAID_OMEN => host.sound("event.mob_effect.raid_omen")?,
            _ => {}
        }
    }
    // `MobEffectInstance.onEffectStarted`, also for an effect that lost.
    if id == ABSORPTION {
        let amount = 4_i32.wrapping_mul(1 + effect.amplifier()) as f32;
        let current = host.absorption()?;
        host.set_absorption(current.max(amount))?;
    }
    Ok(changed)
}

/// `onEffectUpdated` with a refresh of the attributes.
fn effect_updated<H: PlayerEffectHost>(host: &mut H, effect: &Effect) -> Result<()> {
    let state = host.effects()?;
    state.dirty = true;
    state.remove_modifiers(*effect.effect());
    state.put_modifiers(effect);
    refresh_dirty_attributes(host)?;
    let packet = update_effect_packet(host.entity_id(), effect, false);
    host.send(packet)
}

fn effect_removed<H: PlayerEffectHost>(host: &mut H, id: i32) -> Result<()> {
    let state = host.effects()?;
    state.dirty = true;
    state.remove_modifiers(id);
    refresh_dirty_attributes(host)?;
    let packet = remove_effect_packet(host.entity_id(), id);
    host.send(packet)
}

pub fn remove_effect<H: PlayerEffectHost>(host: &mut H, id: i32) -> Result<bool> {
    let state = host.effects()?;
    if state.active.remove(&id).is_none() {
        return Ok(false);
    }
    state.mod_count += 1;
    effect_removed(host, id)?;
    Ok(true)
}

pub fn remove_all_effects<H: PlayerEffectHost>(host: &mut H) -> Result<bool> {
    let ids: Vec<i32> = host.effects()?.active.keys().copied().collect();
    for id in &ids {
        // Java tells the player first and then takes the entry out.
        effect_removed(host, *id)?;
        let state = host.effects()?;
        state.active.remove(id);
        state.mod_count += 1;
    }
    Ok(!ids.is_empty())
}

/// `LivingEntity.refreshDirtyAttributes`.
pub fn refresh_dirty_attributes<H: PlayerEffectHost>(host: &mut H) -> Result<()> {
    let attributes = &mut host.effects()?.attributes;
    let updates = attributes.take_updates();
    let max_health = attributes.value(PlayerAttribute::MaxHealth) as f32;
    let max_absorption = attributes.value(PlayerAttribute::MaxAbsorption) as f32;
    if updates.contains(&PlayerAttribute::MaxHealth.id()) && host.health()? > max_health {
        host.set_health(max_health)?;
    }
    if updates.contains(&PlayerAttribute::MaxAbsorption.id()) && host.absorption()? > max_absorption {
        host.set_absorption(max_absorption)?;
    }
    Ok(())
}

struct Ticker<'a, H>(&'a mut H);

impl<H: PlayerEffectHost> EffectTickHost<i32> for Ticker<'_, H> {
    type Error = anyhow::Error;
    fn should_apply_effect_tick_this_tick(&mut self, id: &i32, tick: i32, amplifier: i32) -> Result<bool> {
        Ok(should_apply(*id, tick, amplifier))
    }
    fn apply_effect_tick(&mut self, effect: &mut Effect, amplifier: i32) -> Result<bool> {
        apply_tick(self.0, *effect.effect(), amplifier)
    }
    fn remove_effect(&mut self, effect: &mut Effect) -> Result<()> {
        remove_effect(self.0, *effect.effect()).map(drop)
    }
    fn on_hidden_effect_promoted(&mut self, effect: &mut Effect) -> Result<()> {
        effect_updated(self.0, effect)
    }
    fn blend_duration_ticks(&mut self, id: &i32) -> Result<i32> {
        Ok(effect_def(*id).map_or(0, |def| def.blend_ticks))
    }
}

/// `LivingEntity.tickEffects`.
pub fn tick_effects<H: PlayerEffectHost>(host: &mut H) -> Result<()> {
    let tick_count = host.tick_count()?;
    let state = host.effects()?;
    let ids: Vec<i32> = state.active.keys().copied().collect();
    let mut mod_count = state.mod_count;
    for id in ids {
        let Some(mut effect) = host.effects()?.active.get(&id).cloned() else { break };
        let alive = effect.tick(tick_count, &mut Ticker(host))?;
        let resend = alive && effect.duration() % 600 == 0;
        let state = host.effects()?;
        let interrupted = state.mod_count != mod_count;
        if !interrupted {
            if alive {
                state.active.insert(id, effect.clone());
            } else {
                state.active.remove(&id);
                state.mod_count += 1;
                mod_count = state.mod_count;
                effect_removed(host, id)?;
            }
        }
        if resend {
            // `onEffectUpdated` without a refresh.
            host.effects()?.dirty = true;
            let packet = update_effect_packet(host.entity_id(), &effect, false);
            host.send(packet)?;
        }
        if interrupted {
            // Java's iterator throws and the loop ends.
            break;
        }
    }
    if host.effects()?.dirty {
        let spectator = host.is_spectator()?;
        let state = host.effects()?;
        state.dirty = false;
        let visuals = state.visuals(spectator)?;
        let ambient = visuals.ambient.unwrap_or(state.published.1);
        state.published = (visuals.invisible, ambient, visuals.particles.len());
        host.publish(visuals)?;
    }
    // The particles themselves are drawn by the clients, but the server takes
    // the same numbers from the player's random source.
    let (invisible, ambient, particles) = host.effects()?.published;
    if particles > 0 {
        let bound = if invisible { 15 } else { 4 } * if ambient { 5 } else { 1 };
        let random = host.random()?;
        if random.next_bounded_i32(bound)? == 0 {
            random.next_bounded_i32(particles as i32)?;
            for _ in 0..3 {
                random.next_f64();
            }
        }
    }
    Ok(())
}

/// `MobEffect.shouldApplyEffectTickThisTick`. `tick` is the remaining duration,
/// or the age of the player for an effect without an end.
fn should_apply(id: i32, tick: i32, amplifier: i32) -> bool {
    let every = |ticks: i32| {
        let interval = ticks.wrapping_shr(amplifier as u32);
        interval <= 0 || tick % interval == 0
    };
    match id {
        REGENERATION => every(50),
        POISON => every(25),
        WITHER => every(40),
        HUNGER | ABSORPTION | BAD_OMEN => true,
        INSTANT_HEALTH | INSTANT_DAMAGE | SATURATION => tick >= 1,
        RAID_OMEN => tick == 1,
        _ => false,
    }
}

/// `MobEffect.applyEffectTick`. `false` ends the effect.
fn apply_tick<H: PlayerEffectHost>(host: &mut H, id: i32, amplifier: i32) -> Result<bool> {
    match id {
        REGENERATION => {
            let max_health = host.effects()?.attributes.value(PlayerAttribute::MaxHealth) as f32;
            if host.health()? < max_health {
                heal(host, 1.)?;
            }
        }
        POISON => {
            if host.health()? > 1. {
                host.hurt(EffectDamage::Magic, 1.)?;
            }
        }
        WITHER => host.hurt(EffectDamage::Wither, 1.)?,
        HUNGER => host.exhaust(0.005_f32 * (amplifier + 1) as f32)?,
        SATURATION => host.eat(amplifier + 1, 1.)?,
        INSTANT_HEALTH => heal(host, 4_i32.wrapping_shl(amplifier as u32).max(0) as f32)?,
        INSTANT_DAMAGE => {
            host.hurt(EffectDamage::Magic, 6_i32.wrapping_shl(amplifier as u32) as f32)?;
        }
        ABSORPTION => return Ok(host.absorption()? > 0.),
        // Villages and raids have no owner, so an omen never turns into one.
        _ => {}
    }
    Ok(true)
}

/// `LivingEntity.heal`.
pub fn heal<H: PlayerEffectHost>(host: &mut H, amount: f32) -> Result<()> {
    let health = host.health()?;
    if health > 0. {
        host.set_health(health + amount)?;
    }
    Ok(())
}

/// `applyInstantenousEffect` on the player that drank the potion.
pub fn apply_instantaneous<H: PlayerEffectHost>(host: &mut H, id: i32, amplifier: i32, scale: f64) -> Result<()> {
    let scaled = |base: i32| (scale * f64::from(base.wrapping_shl(amplifier as u32)) + 0.5) as i32 as f32;
    match id {
        INSTANT_HEALTH => heal(host, scaled(4)),
        INSTANT_DAMAGE => host.hurt(EffectDamage::OwnIndirectMagic, scaled(6)),
        _ => apply_tick(host, id, amplifier).map(drop),
    }
}

/// `MobEffect.onMobHurt` of every active effect: only Infested reacts.
pub fn on_mob_hurt<H: PlayerEffectHost>(host: &mut H) -> Result<()> {
    if !host.effects()?.has(INFESTED) {
        return Ok(());
    }
    let random = host.random()?;
    if random.next_f32() <= 0.1 {
        for _ in 0..random.next_bounded_i32(2)? + 1 {
            random.next_f32();
        }
        host.unowned("silverfish of the infested effect");
    }
    Ok(())
}

/// `LivingEntity.remove(KILLED)`: the effects act once more and are gone.
pub fn on_killed<H: PlayerEffectHost>(host: &mut H) -> Result<()> {
    for (id, what) in [
        (WIND_CHARGED, "gust of the wind charged effect"),
        (WEAVING, "cobwebs of the weaving effect"),
        (OOZING, "slimes of the oozing effect"),
    ] {
        if host.effects()?.has(id) {
            host.unowned(what);
        }
    }
    host.effects()?.clear_silently();
    Ok(())
}

#[cfg(test)]
#[path = "player_effects_tests.rs"]
mod tests;
