// SPDX-License-Identifier: GPL-2.0-only
//! What follows a melee hit: the smash of a mace, the enchantments of both
//! sides and the wear of the weapon.
//!
//! Wind Burst has no owner: it needs an explosion.
use super::*;
use mc121_rust::loot::enchant::item_enchantment_level;

/// The slots of `EquipmentSlot.values()` that a player has, with their slots in
/// the inventory menu and their break events. The main hand moves.
const EQUIPPED: [(EquipmentSlot, usize, u8); 6] = [
    (EquipmentSlot::MainHand, 36, 47),
    (EquipmentSlot::OffHand, 45, 48),
    (EquipmentSlot::Feet, 8, 52),
    (EquipmentSlot::Legs, 7, 51),
    (EquipmentSlot::Chest, 6, 50),
    (EquipmentSlot::Head, 5, 49),
];
/// `MaceItem.SMASH_ATTACK_KNOCKBACK_RADIUS` and its power.
const SMASH_RADIUS: f64 = 3.5;
const SMASH_POWER: f64 = 0.7_f32 as f64;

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

/// `MaceItem.canSmashAttack` of an attacker with this body.
pub(super) fn can_smash(weapon: &ItemStack, body: &EntityPhysicalState) -> bool {
    !weapon.is_empty() && inventory::item_name(weapon.item_id) == Some("mace")
        && body.fall_distance > 1.5 && body.shared_flags & 0x80 == 0
}

impl LivePlayers {
    /// `ItemStack.hurtEnemy`, `EnchantmentHelper.doPostAttackEffects` and
    /// `ItemStack.postHurtEnemy` after a hit on `target`.
    pub(super) fn finish_hit(&mut self, id: i32, target: i32, weapon: &ItemStack, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let body = self.player_motion_runtime.physical(id).context("attacker body missing")?.clone();
        let smash = can_smash(weapon, &body);
        if smash { self.smash(id, target, events)?; }
        let wear = weapon_wear(weapon);
        if let Some(name) = inventory::item_name(weapon.item_id).filter(|_| wear.is_some()) {
            self.award_custom_stat(id, body.uuid, "minecraft:used", &mc121_rust::loot::facts::canonical(name), 1);
        }
        self.post_attack_effects(id, target, weapon, events)?;
        if smash && item_enchantment_level(weapon, "minecraft:wind_burst")? > 0 {
            main_world_interactions::report_once("attack_effect_unavailable", "wind burst");
        }
        if let Some(wear) = wear {
            let slot = self.selected_menu_slot(id)?;
            self.wear_item(id, slot, wear, 47, events)?;
        }
        if smash {
            let entry = self.player_motion_runtime.players.get_mut(&id).context("attacker body missing")?;
            entry.starting_to_fall = None;
            entry.motion.physical.fall_distance = 0.;
            if let Some(lifecycle) = self.player_lifecycle.get_mut(&body.uuid) { lifecycle.fall_distance = 0.; }
        }
        Ok(())
    }
    fn selected_menu_slot(&self, id: i32) -> Result<usize> {
        self.containers.get(&id).context("fighting inventory missing")?.read(|menu| 36 + menu.inventory.selected_hotbar() as usize)
    }

    /// `EnchantmentHelper.doPostAttackEffects`: Thorns of the victim, then Fire
    /// Aspect. Both follow even a hit that did nothing.
    pub(super) fn post_attack_effects(&mut self, id: i32, target: i32, weapon: &ItemStack, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        // An attacker that Thorns killed earlier in this hit has dropped the weapon.
        let armed = !self.is_dead(id) || self.world_context.rules.boolean("keepInventory").context("keepInventory missing")?;
        let equipment = self.player_equipment(target)?;
        for (slot, menu_slot, broken_event) in EQUIPPED {
            let Some(chance) = enchantment_effects::thorns_chance(equipment.get(slot), slot)? else { continue };
            if self.item_runtime.world_random_mut().next_f32() >= chance { continue; }
            let (least, most) = enchantment_effects::THORNS_DAMAGE;
            let random = self.player_random.get_mut(&id).context("attacker RNG missing")?;
            let damage = random.next_f32() * (most - least) + least;
            let position = self.player_motion_runtime.physical(target).context("attacked body missing")?.position_vec();
            let source = DamageSource::from_entity("thorns", SourceEntity { id: target, player: true, position })?;
            self.hurt_registered_player(id, source, damage, events);
            let menu_slot = if slot == EquipmentSlot::MainHand { self.selected_menu_slot(target)? } else { menu_slot };
            self.wear_item(target, menu_slot, enchantment_effects::THORNS_WEAR, broken_event, events)?;
        }
        if armed { self.ignite_player(target, weapon)?; }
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

    /// `MaceItem.hurtEnemy`: the attacker stops falling and everyone near the
    /// victim is pushed away.
    fn smash(&mut self, id: i32, target: i32, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let victim = self.player_motion_runtime.physical(target).context("attacked body missing")?.clone();
        let motion = &mut self.player_motion_runtime.players.get_mut(&id).context("attacker body missing")?.motion;
        let (at, velocity, fallen) = (motion.physical.position_vec(), motion.physical.velocity, motion.physical.fall_distance);
        motion.start_smash_impulse();
        motion.spawn_extra_particles_on_fall |= victim.on_ground();
        let heavy = fallen > 5.;
        self.send_new_velocity(id, Vec3::new(velocity.x, f64::from(0.01_f32), velocity.z), events)?;
        self.play_player_sound(None, at, match (victim.on_ground(), heavy) {
            (true, true) => "item.mace.smash_ground_heavy",
            (true, false) => "item.mace.smash_ground",
            _ => "item.mace.smash_air",
        }, 1., events)?;

        // Entity.getOnPos
        let on = victim.supporting_block.unwrap_or_else(|| (
            java_floor(victim.position.x), java_floor(victim.position.y - f64::from(1e-5_f32)), java_floor(victim.position.z)));
        let recipients = self.registry.snapshot().iter().filter(|player| {
            Vec3::new(player.position.x - f64::from(on.0), player.position.y - f64::from(on.1), player.position.z - f64::from(on.2))
                .length_squared() < 64. * 64.
        }).map(|player| player.entity_id).collect::<Vec<_>>();
        if !recipients.is_empty() {
            let _ = events.send(PlayerEvent::WorldAudience { recipients: Arc::new(recipients),
                packets: Arc::new(vec![mc121_rust::item_effects::level_event_packet(2013, on, 750, false)]) });
        }

        let area = victim.bounds.inflate(Vec3::new(SMASH_RADIUS, SMASH_RADIUS, SMASH_RADIUS));
        for other in self.players_in(&area) {
            let body = self.player_motion_runtime.physical(other).context("pushed body missing")?;
            let away = body.position_vec().subtract(victim.position_vec());
            if other == id || other == target || away.length_squared() > SMASH_RADIUS * SMASH_RADIUS || self.allied(id, other) { continue; }
            let distance = away.length_squared().sqrt();
            let power = (SMASH_RADIUS - distance) * SMASH_POWER * if heavy { 2. } else { 1. }
                * (1. - self.attribute(other, PlayerAttribute::KnockbackResistance)?);
            if power > 0. {
                let push = |along: f64| if distance < 1.0E-4 { 0. } else { along / distance * power };
                let old = body.velocity;
                self.send_new_velocity(other, Vec3::new(old.x + push(away.x), old.y + SMASH_POWER, old.z + push(away.z)), events)?;
            }
        }
        Ok(())
    }
    /// The players whose boxes touch `area`, without spectators and bodies that
    /// have disappeared.
    pub(super) fn players_in(&self, area: &Aabb) -> Vec<i32> {
        self.player_motion_runtime.players.iter()
            .filter(|(id, entry)| entry.motion.physical.bounds.intersects(area)
                && self.player_combat.players.get(id).is_some_and(|state| !state.removed)
                && self.registry.get(**id).is_some_and(|player| player.gamemode != 3))
            .map(|(id, _)| *id).collect()
    }
    fn send_new_velocity(&mut self, id: i32, velocity: Vec3, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        self.set_player_velocity(id, velocity);
        let _ = events.send(PlayerEvent::WorldAudience {
            recipients: Arc::new(vec![id]), packets: Arc::new(vec![entity::velocity_packet(id, velocity)?]) });
        Ok(())
    }
}
