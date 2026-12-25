// SPDX-License-Identifier: GPL-2.0-only
//! Enchantments that act on the place where a player stands
//! (`EnchantmentEffectComponents.LOCATION_CHANGED` and `TICK`).
//!
//! Soul Speed is the only vanilla enchantment with location attributes. Its
//! effects stay active until a later check fails or the boots come off, so the
//! active set belongs to the entity and not to the stack. Frost Walker only
//! freezes a disc of water.

use super::attributes::{linear, PlayerAttribute};
use crate::effects::attribute_instance::Operation;
use crate::entity_state::java_floor;
use crate::geometry::Vec3;
use crate::placement::in_block_tag;
use crate::player_attributes::PlayerAttributes;

const SOUL_SPEED_MODIFIER: &str = "minecraft:enchantment.soul_speed";
/// `horizontal_speed` in blocks per second that counts as walking.
const WALKING_SPEED: f64 = 9.999_999_747_378_752e-6;
/// `Entity.getOnPos(0.500001F)`, the block that affects the movement.
pub const MOVEMENT_BLOCK_OFFSET: f32 = 0.500_001;

pub fn is_soul_speed_block(state: u32) -> bool {
    in_block_tag(state, "minecraft:soul_speed_blocks")
}

/// What the entity predicates of the enchantment ask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    pub flying: bool,
    pub passenger: bool,
    pub on_ground: bool,
    /// The block that affects the movement is in `#soul_speed_blocks`.
    pub on_soul_block: bool,
}

/// `LivingEntity.activeLocationDependentEnchantments` and `lastPos`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocationEffects {
    speed: bool,
    efficiency: bool,
    last_block: Option<(i32, i32, i32)>,
    /// Frost Walker discs that Main still has to freeze: position and level.
    pub discs: Vec<(Vec3, i32)>,
}

impl LocationEffects {
    /// Whether the entity ticks in another block than the last time.
    pub fn enter_block(&mut self, block: (i32, i32, i32)) -> bool {
        self.last_block.replace(block) != Some(block)
    }

    /// `runLocationChangedEffects` of Soul Speed. `roll` is the `random_chance`
    /// of the wear, which Java draws before it looks at the block. Returns
    /// whether the boots lose one durability.
    pub fn run_soul_speed(
        &mut self,
        level: i32,
        at: Standing,
        roll: f32,
        attributes: &mut PlayerAttributes,
    ) -> bool {
        // An active effect outlasts a jump, but not a flight.
        let speed = !at.passenger
            && !at.flying
            && (at.on_soul_block || (self.speed && !at.on_ground));
        let changes = [
            (&mut self.speed, speed, PlayerAttribute::MovementSpeed, linear(0.0405, 0.0105, level)),
            (&mut self.efficiency, at.on_soul_block, PlayerAttribute::MovementEfficiency, 1.),
        ];
        for (active, matches, attribute, amount) in changes {
            if matches && !*active {
                let id = format!("{SOUL_SPEED_MODIFIER}/feet");
                attributes.put(attribute, &id, f64::from(amount), Operation::AddValue, false);
            } else if !matches && *active {
                attributes.remove(attribute, &format!("{SOUL_SPEED_MODIFIER}/feet"));
            }
            *active = matches;
        }
        roll < 0.04 && at.on_ground && at.on_soul_block
    }

    /// `stopLocationBasedEffects` of Soul Speed.
    pub fn stop_soul_speed(&mut self, attributes: &mut PlayerAttributes) {
        for (active, attribute) in [
            (&mut self.speed, PlayerAttribute::MovementSpeed),
            (&mut self.efficiency, PlayerAttribute::MovementEfficiency),
        ] {
            if std::mem::take(active) {
                attributes.remove(attribute, &format!("{SOUL_SPEED_MODIFIER}/feet"));
            }
        }
    }
}

/// The blocks of a Frost Walker disc in the order in which `ReplaceDisk` visits
/// them. It asks for water below air there, and for nobody in the way.
pub fn frost_walker_disc(position: Vec3, level: i32) -> Vec<(i32, i32, i32)> {
    let radius = linear(3., 1., level).clamp(0., 16.) as i32;
    let center = (java_floor(position.x), java_floor(position.y) - 1, java_floor(position.z));
    let mut disc = Vec::new();
    for z in center.2 - radius..=center.2 + radius {
        for x in center.0 - radius..=center.0 + radius {
            let (dx, dz) = (f64::from(x) + 0.5 - position.x, f64::from(z) + 0.5 - position.z);
            if dx * dx + dz * dz < f64::from(radius * radius) {
                disc.push((x, center.1, z));
            }
        }
    }
    disc
}

/// The condition that the particles and the sound of Soul Speed share.
/// `movement` is `Entity.getKnownMovement`, in blocks per tick.
pub fn soul_speed_tick(at: Standing, tick_count: i32, movement: Vec3) -> bool {
    let (x, z) = (movement.x * 20., movement.z * 20.);
    tick_count % 5 == 0
        && !at.flying
        && at.on_ground
        && at.on_soul_block
        && x * x + z * z >= WALKING_SPEED * WALKING_SPEED
}

/// The `random_chance` of the sound, drawn every tick.
pub fn soul_speed_sound(roll: f32) -> bool {
    roll < 0.35
}

/// One soul particle: its position and its velocity.
pub fn soul_particle(
    position: Vec3,
    width: f32,
    movement: Vec3,
    mut next_double: impl FnMut() -> f64,
) -> (Vec3, Vec3) {
    let mut inside = |center: f64| center + (next_double() - 0.5) * f64::from(width);
    let x = inside(position.x);
    let z = inside(position.z);
    let scale = f64::from(-0.2_f32);
    (
        Vec3::new(x, position.y + f64::from(0.1_f32), z),
        Vec3::new(movement.x * scale, f64::from(0.1_f32), movement.z * scale),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOUL: Standing =
        Standing { flying: false, passenger: false, on_ground: true, on_soul_block: true };
    const STONE: Standing = Standing { on_soul_block: false, ..SOUL };
    const NO_WEAR: f32 = 0.5;

    fn values(attributes: &PlayerAttributes) -> (f64, f64) {
        (
            attributes.value(PlayerAttribute::MovementSpeed),
            attributes.value(PlayerAttribute::MovementEfficiency),
        )
    }

    #[test]
    fn soul_speed_comes_with_the_block_and_goes_with_it() {
        let mut effects = LocationEffects::default();
        let mut attributes = PlayerAttributes::default();
        let (base, _) = values(&attributes);
        for (level, bonus) in [(1, 0.0405_f32), (3, 0.0405 + 0.0105 * 2.)] {
            effects.run_soul_speed(level, STONE, NO_WEAR, &mut attributes);
            assert_eq!(values(&attributes), (base, 0.));
            effects.run_soul_speed(level, SOUL, NO_WEAR, &mut attributes);
            assert_eq!(values(&attributes), (base + f64::from(bonus), 1.));
            // Another soul block adds nothing.
            effects.run_soul_speed(level, SOUL, NO_WEAR, &mut attributes);
            assert_eq!(values(&attributes), (base + f64::from(bonus), 1.));
            effects.run_soul_speed(level, STONE, NO_WEAR, &mut attributes);
            assert_eq!(values(&attributes), (base, 0.));
        }
    }

    #[test]
    fn a_jump_keeps_the_speed_but_not_the_efficiency() {
        let air = Standing { on_ground: false, ..STONE };
        let mut attributes = PlayerAttributes::default();
        let (base, _) = values(&attributes);
        let mut effects = LocationEffects::default();
        effects.run_soul_speed(1, air, NO_WEAR, &mut attributes);
        assert_eq!(values(&attributes), (base, 0.));
        effects.run_soul_speed(1, SOUL, NO_WEAR, &mut attributes);
        effects.run_soul_speed(1, air, NO_WEAR, &mut attributes);
        assert_eq!(values(&attributes), (base + f64::from(0.0405_f32), 0.));
        effects.run_soul_speed(1, Standing { flying: true, ..air }, NO_WEAR, &mut attributes);
        assert_eq!(values(&attributes), (base, 0.));
        // Flying over a soul block still removes its slowness.
        effects.run_soul_speed(1, Standing { flying: true, ..SOUL }, NO_WEAR, &mut attributes);
        assert_eq!(values(&attributes), (base, 1.));
    }

    #[test]
    fn taking_the_boots_off_stops_both_effects() {
        let mut effects = LocationEffects::default();
        let mut attributes = PlayerAttributes::default();
        let before = values(&attributes);
        effects.run_soul_speed(2, SOUL, NO_WEAR, &mut attributes);
        effects.stop_soul_speed(&mut attributes);
        assert_eq!(values(&attributes), before);
        effects.run_soul_speed(2, SOUL, NO_WEAR, &mut attributes);
        assert!(values(&attributes) > before);
    }

    #[test]
    fn only_a_step_on_the_ground_of_a_soul_block_wears_the_boots() {
        let mut effects = LocationEffects::default();
        let mut attributes = PlayerAttributes::default();
        for (at, roll, wears) in [
            (SOUL, 0.039, true),
            (SOUL, 0.04, false),
            (STONE, 0., false),
            (Standing { on_ground: false, ..SOUL }, 0., false),
        ] {
            for level in 1..=3 {
                assert_eq!(effects.run_soul_speed(level, at, roll, &mut attributes), wears);
            }
        }
    }

    #[test]
    fn particles_need_a_walk_on_a_soul_block_in_every_fifth_tick() {
        let walk = Vec3::new(0.1, 0., 0.);
        assert!(soul_speed_tick(SOUL, 10, walk));
        assert!(!soul_speed_tick(SOUL, 11, walk));
        assert!(!soul_speed_tick(STONE, 10, walk));
        assert!(!soul_speed_tick(Standing { flying: true, ..SOUL }, 10, walk));
        assert!(!soul_speed_tick(SOUL, 10, Vec3::new(0., 3., 0.)));
        let mut rolls = [0.75, 0.25].into_iter();
        let (at, velocity) =
            soul_particle(Vec3::new(1., 2., 3.), 0.6, walk, || rolls.next().unwrap());
        let quarter = f64::from(0.6_f32) / 4.;
        assert_eq!(at, Vec3::new(1. + quarter, 2. + f64::from(0.1_f32), 3. - quarter));
        assert_eq!(velocity, Vec3::new(0.1 * f64::from(-0.2_f32), f64::from(0.1_f32), 0. * f64::from(-0.2_f32)));
    }

    #[test]
    fn a_frost_walker_disc_lies_below_the_feet() {
        let disc = frost_walker_disc(Vec3::new(0.5, 64., 0.5), 1);
        // Everything closer than three blocks, row by row.
        assert_eq!(disc.len(), 25);
        assert_eq!((disc[0], disc[24]), ((-2, 63, -2), (2, 63, 2)));
        assert_eq!(disc[1], (-1, 63, -2));
        assert_eq!(frost_walker_disc(Vec3::new(0.5, 64., 0.5), 2).len(), 45);
        assert!(frost_walker_disc(Vec3::new(-0.9, 63.5, 0.1), 1).iter().all(|at| at.1 == 62));
    }

    #[test]
    fn an_entity_enters_its_first_block_and_every_other_one_once() {
        let mut effects = LocationEffects::default();
        assert!(effects.enter_block((0, 0, 0)) && !effects.enter_block((0, 0, 0)));
        assert!(effects.enter_block((0, 1, 0)));
    }

    #[test]
    fn soul_sand_and_soul_soil_are_soul_speed_blocks() {
        for (name, expected) in [("soul_sand", true), ("soul_soil", true), ("sand", false)] {
            let state = crate::placement::block_named(&format!("minecraft:{name}")).unwrap();
            assert_eq!(is_soul_speed_block(state), expected, "{name}");
        }
    }
}
