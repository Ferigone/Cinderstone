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
    fn boots_soul_speed(&self, id: i32) -> Result<i32> {
        let boots = self.containers.get(&id).context("location effect inventory missing")?
            .read(|menu| menu.inventory.slot(FEET_SLOT).cloned())?.context("feet slot missing")?;
        soul_speed_level(&boots, EquipmentSlot::Feet)
    }

    /// `EnchantmentHelper.runLocationChangedEffects` for the worn boots.
    fn run_boots(&mut self, id: i32, world: &mut WorldBackend, body: &EntityPhysicalState,
        events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let level = self.boots_soul_speed(id)?;
        if level == 0 { return Ok(()); }
        let at = self.standing(world, body)?;
        let PlayerEffects { attributes, location, .. } = self.player_effects.get_mut(&id).context("location effect owner missing")?;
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
            if self.boots_soul_speed(id)? == 0 { return Ok(()); }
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
}
