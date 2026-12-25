// SPDX-License-Identifier: GPL-2.0-only
//! `ServerboundInteractPacket` and `Player.attack` against other players.
//!
//! No other entity in the native world can be attacked. Interacting with one
//! has no effect either, because no item or player answers it. Without an owner
//! are the smash of a mace, which hits like any other weapon here, and Thorns.
use super::*;
use crate::main_player_damage::{knockback, DamageSource, SourceEntity};
use mc121_rust::{
    combat::{
        attributes::PlayerAttribute,
        enchantment_effects,
    },
    effects::mob_effects::BLINDNESS,
    entity_state::{java_floor, EntityPhysicalState},
    equipment::EquipmentSlot,
    geometry::{vanilla_cos, vanilla_sin},
};

const DAMAGE_INDICATOR: i32 = 6;
const SWEEP_ATTACK: i32 = 61;

/// The decoded packet: the target, whether it is an attack, and whether the
/// client holds the sneak key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Interaction {
    pub target: i32,
    pub attack: bool,
    pub secondary: bool,
}
impl Interaction {
    pub(super) fn decode(payload: &[u8]) -> Result<Self> {
        let mut fields = Reader::new(payload);
        let target = fields.varint()?;
        let action = fields.varint()?;
        match action {
            0 => { ensure!((0..=1).contains(&fields.varint()?), "invalid interaction hand"); }
            1 => {}
            2 => {
                for _ in 0..3 { fields.f32()?; }
                ensure!((0..=1).contains(&fields.varint()?), "invalid interaction hand");
            }
            _ => bail!("unknown entity interaction {action}"),
        }
        let secondary = fields.bool()?;
        fields.finish()?;
        Ok(Self { target, attack: action == 1, secondary })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct AttackOutcome {
    /// The inventory slot of the weapon and how much the hit wears it.
    wear: Option<(usize, i32)>,
    pub stops_sprinting: bool,
    /// The client attacked something that no vanilla client can.
    pub invalid: bool,
}

/// The attack-relevant kind of a held item and what one hit wears off it.
fn weapon_wear(stack: &ItemStack) -> Option<i32> {
    let name = inventory::item_name(stack.item_id).filter(|_| !stack.is_empty())?;
    if name.ends_with("_sword") || matches!(name, "trident" | "mace") {
        Some(1)
    } else if ["_pickaxe", "_axe", "_shovel", "_hoe"].iter().any(|kind| name.ends_with(kind)) {
        Some(2)
    } else {
        None
    }
}

fn particles(at: Vec3, spread: [f32; 3], speed: f32, count: i32, kind: i32) -> Packet {
    Packet { id: 0x29, payload: encoded(|w| {
        w.bool(false).f64(at.x).f64(at.y).f64(at.z).f32(spread[0]).f32(spread[1]).f32(spread[2]).f32(speed).i32(count).varint(kind);
    }) }
}

impl LivePlayers {
    /// `ServerLevel.sendParticles`: everyone within 32 blocks.
    fn send_particles(&self, at: Vec3, packet: Packet, events: &broadcast::Sender<PlayerEvent>) {
        let recipients = self.registry.snapshot().iter().filter(|player| {
            let block = [player.position.x, player.position.y, player.position.z].map(|value| f64::from(java_floor(value)) + 0.5);
            Vec3::new(block[0], block[1], block[2]).subtract(at).length_squared() < 1024.
        }).map(|player| player.entity_id).collect::<Vec<_>>();
        if !recipients.is_empty() {
            let _ = events.send(PlayerEvent::WorldAudience { recipients: Arc::new(recipients), packets: Arc::new(vec![packet]) });
        }
    }
    fn allied(&self, one: i32, other: i32) -> bool {
        let team = |id| self.gameplay.scoreboard.players_team(&self.registry.get(id)?.profile.name).map(|team| team.name.as_str());
        team(one).is_some_and(|name| team(other) == Some(name))
    }
    /// `LivingEntity.knockback` on a registered player.
    fn knock_player_back(&mut self, id: i32, strength: f64, x: f64, z: f64) -> Result<()> {
        let resistance = self.attribute(id, PlayerAttribute::KnockbackResistance)?;
        let body = self.player_motion_runtime.physical(id).context("knocked back body missing")?;
        let math = self.math_random.as_ref().context("Math.random owner missing")?;
        if let Some(velocity) = knockback(body.velocity, body.on_ground(), resistance, strength, x, z, || math.next_f64())? {
            self.set_player_velocity(id, velocity);
        }
        Ok(())
    }

    /// `Player.attack(target)` for two registered players.
    fn attack_player(&mut self, id: i32, target: i32, events: &broadcast::Sender<PlayerEvent>) -> Result<AttackOutcome> {
        let attacker = self.registry.get(id).context("attacker missing")?.clone();
        let body = self.player_motion_runtime.physical(id).context("attacker body missing")?.clone();
        let equipment = self.player_equipment(id)?;
        let weapon = equipment.get(EquipmentSlot::MainHand).clone();
        let at = body.position_vec();
        let sprinting = self.pending_metadata.get(&id).copied().unwrap_or(attacker.metadata).flags & 0x08 != 0;
        let enchanted = |damage: f32| enchantment_effects::attack_damage(&weapon, "minecraft:player", damage);

        let mut damage = self.attribute(id, PlayerAttribute::AttackDamage)? as f32;
        let mut bonus = enchanted(damage)? - damage;
        let delay = (1. / self.attribute(id, PlayerAttribute::AttackSpeed)? * 20.) as f32;
        let ticker = &mut self.player_motion_runtime.players.get_mut(&id).context("attacker body missing")?.body.attack_strength_ticker;
        let scale = ((*ticker as f32 + 0.5) / delay).clamp(0., 1.);
        *ticker = 0;
        damage *= 0.2 + scale * scale * 0.8;
        bonus *= scale;
        if damage <= 0. && bonus <= 0. { return Ok(AttackOutcome::default()); }

        let full = scale > 0.9;
        let rush = sprinting && full;
        if rush { self.play_player_sound(None, at, "player.attack.knockback", 1., events)?; }
        if !weapon.is_empty() && inventory::item_name(weapon.item_id) == Some("mace") && body.fall_distance > 1.5 {
            main_world_interactions::report_once("attack_effect_unavailable", "mace smash");
        }
        let critical = full && body.fall_distance > 0. && !body.on_ground() && !body.was_touching_water && !sprinting
            && !self.has_effect(id, BLINDNESS);
        if critical { damage *= 1.5; }
        let sweep = full && !critical && !rush && body.on_ground()
            && f64::from(body.walk_dist - body.walk_dist_old) < f64::from(self.attribute(id, PlayerAttribute::MovementSpeed)? as f32)
            && !weapon.is_empty() && inventory::item_name(weapon.item_id).is_some_and(|name| name.ends_with("_sword"));

        let health = self.player_health(target).context("attacked health missing")?;
        let remembered = self.player_motion_runtime.velocity(target).context("attacked body missing")?;
        let source = DamageSource::from_entity("player_attack", SourceEntity { id, player: true, position: at })?;
        if !self.hurt_registered_player(target, source, damage + bonus, events) {
            self.play_player_sound(None, at, "player.attack.nodamage", 1., events)?;
            return Ok(AttackOutcome::default());
        }

        let turn = body.position.yaw * (std::f32::consts::PI / 180.);
        let (sin, cos) = (vanilla_sin(turn), vanilla_cos(turn));
        let push = enchantment_effects::attack_knockback(&weapon, self.attribute(id, PlayerAttribute::AttackKnockback)? as f32)?
            + if rush { 1. } else { 0. };
        let mut outcome = AttackOutcome::default();
        if push > 0. {
            self.knock_player_back(target, f64::from(push * 0.5), f64::from(sin), f64::from(-cos))?;
            let own = self.player_motion_runtime.velocity(id).context("attacker body missing")?;
            self.set_player_velocity(id, Vec3::new(own.x * 0.6, own.y, own.z * 0.6));
            outcome.stops_sprinting = true;
        }
        if sweep {
            let swept = 1. + self.attribute(id, PlayerAttribute::SweepingDamageRatio)? as f32 * damage;
            let area = self.player_motion_runtime.physical(target).context("attacked body missing")?.bounds.inflate(Vec3::new(1., 0.25, 1.));
            let near = self.player_motion_runtime.players.iter()
                .filter(|(other, entry)| **other != id && **other != target
                    && entry.motion.physical.bounds.intersects(&area)
                    && entry.motion.physical.position_vec().subtract(at).length_squared() < 9.)
                .map(|(other, _)| *other).collect::<Vec<_>>();
            for other in near {
                let gone = self.combat(other)?.removed || self.registry.get(other).map_or(true, |player| player.gamemode == 3);
                if gone || self.allied(id, other) { continue; }
                self.knock_player_back(other, f64::from(0.4_f32), f64::from(sin), f64::from(-cos))?;
                // Fire Aspect follows even a hit that did nothing.
                self.hurt_registered_player(other, source, enchanted(swept)? * scale, events);
                self.ignite_player(other, &weapon)?;
            }
            self.play_player_sound(None, at, "player.attack.sweep", 1., events)?;
            let front = Vec3::new(at.x - f64::from(sin), body.bounds.min_y + f64::from(body.height) * 0.5, at.z + f64::from(cos));
            self.send_particles(front, particles(front, [-sin, 0., cos], 0., 0, SWEEP_ATTACK), events);
        }
        // The victim learns its new velocity, but the server keeps the old one:
        // the client moves itself.
        if std::mem::take(&mut self.combat(target)?.hurt_marked) {
            let velocity = self.player_motion_runtime.velocity(target).context("attacked body missing")?;
            let _ = events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(vec![target]), packets: Arc::new(vec![entity::velocity_packet(target, velocity)?]) });
            self.set_player_velocity(target, remembered);
        }
        let shine = |animation: u8| Packet { id: 0x03, payload: encoded(|w| { w.varint(target).u8(animation); }) };
        if critical {
            self.play_player_sound(None, at, "player.attack.crit", 1., events)?;
            self.broadcast_from(id, shine(4), events)?;
        }
        if !critical && !sweep {
            self.play_player_sound(None, at, if full { "player.attack.strong" } else { "player.attack.weak" }, 1., events)?;
        }
        if bonus > 0. { self.broadcast_from(id, shine(5), events)?; }

        self.ignite_player(target, &weapon)?;
        if let Some(wear) = weapon_wear(&weapon) {
            let slot = self.containers.get(&id).context("attacker inventory missing")?.read(|menu| 36 + menu.inventory.selected_hotbar() as usize)?;
            outcome.wear = Some((slot, wear));
        }
        let dealt = health - self.player_health(target).unwrap_or(0.);
        self.award_custom_stat(id, attacker.profile.uuid, "minecraft:custom", "minecraft:damage_dealt", (dealt * 10. + 0.5).floor() as i32);
        if dealt > 2. {
            let victim = self.player_motion_runtime.physical(target).context("attacked body missing")?;
            let middle = Vec3::new(victim.position.x, victim.bounds.min_y + f64::from(victim.height) * 0.5, victim.position.z);
            self.send_particles(middle, particles(middle, [0.1, 0., 0.1], 0.2, (f64::from(dealt) * 0.5) as i32, DAMAGE_INDICATOR), events);
        }
        let lifecycle = self.player_lifecycle.get_mut(&attacker.profile.uuid).context("attacker lifecycle missing")?;
        main_player_food::cause_exhaustion(lifecycle, 0.1);
        Ok(outcome)
    }
    /// `ItemStack.hurtEnemy` and `postHurtEnemy` of the attacker's weapon.
    fn wear_weapon(&mut self, id: i32, slot: usize, wear: i32, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let uuid = self.registry.get(id).context("attacker missing")?.profile.uuid;
        let item = self.containers.get(&id).context("attacker inventory missing")?
            .read(|menu| menu.inventory.slot(slot).map(|stack| stack.item_id))?.context("weapon slot missing")?;
        if let Some(name) = inventory::item_name(item) {
            let name = mc121_rust::loot::facts::canonical(name);
            self.award_custom_stat(id, uuid, "minecraft:used", &name, 1);
        }
        self.wear_item(id, slot, wear, 47, events)?;
        Ok(())
    }
    /// Fire Aspect of `EnchantmentHelper.doPostAttackEffects`.
    fn ignite_player(&mut self, id: i32, weapon: &ItemStack) -> Result<()> {
        let seconds = enchantment_effects::fire_aspect_seconds(weapon)?;
        if seconds <= 0. { return Ok(()); }
        let burning = self.attribute(id, PlayerAttribute::BurningTime)?;
        let body: &mut EntityPhysicalState = &mut self.player_motion_runtime.players.get_mut(&id).context("burning body missing")?.motion.physical;
        let ticks = (f64::from((seconds * 20.).floor()) * burning).ceil() as i32;
        if body.remaining_fire_ticks < ticks {
            body.remaining_fire_ticks = if body.invulnerable { ticks.min(1) } else { ticks };
            if let Some(lifecycle) = self.player_lifecycle.get_mut(&body.uuid) {
                lifecycle.remaining_fire_ticks = body.remaining_fire_ticks;
            }
        }
        Ok(())
    }
}

impl Server {
    pub(super) fn is_player_dead(&self, id: i32) -> Result<bool> {
        Ok(self.players.read().map_err(|_| anyhow!("player registry lock poisoned"))?.is_dead(id))
    }
    /// `ServerGamePacketListenerImpl.handleInteract`.
    pub(super) async fn interact_entity(&self, id: i32, interaction: Interaction) -> Result<AttackOutcome> {
        if !interaction.attack { return Ok(AttackOutcome::default()); }
        let (now, border) = self.dig_context()?;
        let mut world = self.world.write().await;
        let mut players = self.players.write().map_err(|_| anyhow!("player registry lock poisoned"))?;
        let players = &mut *players;
        let handle = players.item_runtime.entity_handle(interaction.target);
        let item = players.item_runtime.item(interaction.target).map(|item| &item.physical);
        let orb = handle.and_then(|handle| players.experience_runtime.physical(handle));
        let gone = players.player_combat.players.get(&interaction.target).map_or(true, |state| state.removed);
        let invalid = interaction.target == id || item.is_some() || orb.is_some();
        let (Some(body), Some(target)) = (players.player_motion_runtime.physical(id),
            players.player_motion_runtime.physical(interaction.target).or(item).or(orb)) else { return Ok(AttackOutcome { invalid, ..AttackOutcome::default() }) };
        let block = (java_floor(target.position.x), java_floor(target.position.y), java_floor(target.position.z));
        let eyes = Vec3::new(body.position.x, body.eye_y(), body.position.z);
        let reach = players.attribute(id, PlayerAttribute::EntityInteractionRange)? + 1.;
        if !main_block_break::within_border(border, block) || target.bounds.distance_squared(eyes) >= reach * reach {
            return Ok(AttackOutcome::default());
        }
        if invalid { return Ok(AttackOutcome { invalid: true, ..AttackOutcome::default() }); }
        if gone || players.is_dead(id) { return Ok(AttackOutcome::default()); }
        let result = players.attack_player(id, interaction.target, &self.entity_events);
        self.process_deaths_locked(&mut world, players, now, border);
        // The death message still names a weapon that breaks on this hit.
        let result = result.and_then(|outcome| {
            if let Some((slot, wear)) = outcome.wear { players.wear_weapon(id, slot, wear, &self.entity_events)?; }
            Ok(outcome)
        });
        // An owner that refuses one part of a hit does not end the connection.
        Ok(result.unwrap_or_else(|error| {
            eprintln!("{}", json!({"event":"player_attack_incomplete","entity_id":id,"target":interaction.target,"reason":format!("{error:#}")}));
            AttackOutcome::default()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactions_decode_every_action() {
        let packet = |write: &dyn Fn(&mut Writer)| { let mut w = Writer::new(); write(&mut w); w.into_inner() };
        let attack = packet(&|w| { w.varint(300).varint(1).bool(true); });
        assert_eq!(Interaction::decode(&attack).unwrap(), Interaction { target: 300, attack: true, secondary: true });
        let use_on = packet(&|w| { w.varint(5).varint(0).varint(1).bool(false); });
        assert_eq!(Interaction::decode(&use_on).unwrap(), Interaction { target: 5, attack: false, secondary: false });
        let use_at = packet(&|w| { w.varint(5).varint(2).f32(0.).f32(1.).f32(0.).varint(0).bool(false); });
        assert!(!Interaction::decode(&use_at).unwrap().attack);
        assert!(Interaction::decode(&packet(&|w| { w.varint(5).varint(3).bool(false); })).is_err());
    }
}
