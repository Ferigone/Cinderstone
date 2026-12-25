//! `FrostedIceBlock`: the ice of Frost Walker ages in scheduled ticks and melts.

use crate::inventory::{block_state_property, block_state_with_properties};
use crate::lighting::state_properties;
use crate::placement::block_named;
use crate::redstone::{block, step, Position, RedstoneWorld, DIRECTIONS};
use crate::tick::TickPriority;
use anyhow::{Context, Result};
use std::collections::BTreeMap;

const MAX_AGE: i32 = 3;

pub fn is_frosted_ice(state: u32) -> Result<bool> {
    Ok(block(state)?.name == "minecraft:frosted_ice")
}

fn age(state: u32) -> Result<i32> {
    Ok(block_state_property(state, "age").context("frosted ice has no age")?.parse()?)
}

/// `Mth.nextInt` over the level random, then `Level.scheduleTick`.
fn schedule(world: &mut impl RedstoneWorld, at: Position, state: u32, min: i32, max: i32) -> Result<()> {
    let delay = world.random_below(max - min + 1)? + min;
    world.schedule(at, state, delay, TickPriority::Normal)
}

/// Also called for a new age, as Java does for every changed state.
pub fn on_place(world: &mut impl RedstoneWorld, at: Position, state: u32) -> Result<()> {
    schedule(world, at, state, 60, 120)
}

pub fn tick(world: &mut impl RedstoneWorld, at: Position, state: u32) -> Result<()> {
    let melts = (world.random_below(3)? == 0 || fewer_neighbors_than(world, at, 4)?)
        && world.local_brightness(at)? > 11 - age(state)? - i32::from(state_properties(state)?.opacity)
        && slightly_melt(world, at, state)?;
    if !melts {
        return schedule(world, at, state, 20, 40);
    }
    for direction in DIRECTIONS {
        let next = step(at, direction);
        let neighbor = world.block(next)?;
        if is_frosted_ice(neighbor)? && !slightly_melt(world, next, neighbor)? {
            schedule(world, next, neighbor, 20, 40)?;
        }
    }
    Ok(())
}

pub fn neighbor_changed(world: &mut impl RedstoneWorld, at: Position, state: u32, source: u32) -> Result<()> {
    if is_frosted_ice(source)? && fewer_neighbors_than(world, at, 2)? {
        melt(world, at, state)?;
    }
    Ok(())
}

/// Whether the ice is gone. Ice whose edit had to be refused counts as left, so
/// that it is ticked again.
fn slightly_melt(world: &mut impl RedstoneWorld, at: Position, state: u32) -> Result<bool> {
    let age = age(state)?;
    if age < MAX_AGE {
        let older = BTreeMap::from([("age".to_owned(), (age + 1).to_string())]);
        world.set_block(at, block_state_with_properties(state, &older)?, 2)?;
        return Ok(false);
    }
    melt(world, at, state)
}

/// `IceBlock.melt`. The neighbours hear of it before the caller goes on; the
/// water schedules its own fluid tick when it is placed.
fn melt(world: &mut impl RedstoneWorld, at: Position, state: u32) -> Result<bool> {
    world.set_block(at, block_named("minecraft:water")?, 3)?;
    let melted = !is_frosted_ice(world.block(at)?)?;
    if melted {
        world.update_neighbors(at, state, None)?;
    }
    Ok(melted)
}

fn fewer_neighbors_than(world: &mut impl RedstoneWorld, at: Position, limit: usize) -> Result<bool> {
    let mut count = 0;
    for direction in DIRECTIONS {
        if is_frosted_ice(world.block(step(at, direction))?)? {
            count += 1;
            if count >= limit {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Direction;
    use crate::redstone::{self, RedstoneRuntime, SignalWorld};
    use anyhow::bail;
    use std::collections::VecDeque;

    /// A level in which notifications run at once, with scripted random draws.
    #[derive(Default)]
    struct Level {
        blocks: BTreeMap<Position, u32>,
        draws: VecDeque<(i32, i32)>,
        light: i32,
        ticks: Vec<(Position, i32)>,
        refuse: bool,
    }
    impl SignalWorld for Level {
        fn block(&mut self, p: Position) -> Result<u32> { Ok(self.blocks.get(&p).copied().unwrap_or(0)) }
    }
    impl RedstoneWorld for Level {
        fn set_block(&mut self, p: Position, s: u32, _: u32) -> Result<()> {
            if self.refuse { return Ok(()); }
            let old = self.blocks.insert(p, s).unwrap_or(0);
            redstone::on_changed_after_fluid(self, p, old, s)
        }
        fn schedule(&mut self, p: Position, _: u32, delay: i32, _: TickPriority) -> Result<()> {
            // LevelTicks keeps the first tick of a block.
            if self.ticks.iter().all(|tick| tick.0 != p) { self.ticks.push((p, delay)); }
            Ok(())
        }
        fn has_scheduled(&self, _: Position, _: u32) -> Result<bool> { bail!("unused") }
        fn will_tick(&mut self, _: Position, _: u32) -> Result<bool> { bail!("unused") }
        fn update_neighbors(&mut self, p: Position, source: u32, _: Option<Direction>) -> Result<()> {
            for direction in redstone::NEIGHBOR_ORDER {
                redstone::neighbor_changed(self, step(p, direction), source)?;
            }
            Ok(())
        }
        fn sound(&mut self, _: Position, _: i32, _: f32, _: f32) -> Result<()> { bail!("unused") }
        fn game_event(&mut self, _: Position, _: &'static str) -> Result<()> { bail!("unused") }
        fn level_event(&mut self, _: Position, _: i32, _: i32) -> Result<()> { bail!("unused") }
        fn entities_on_plate(&mut self, _: Position, _: bool) -> Result<usize> { bail!("unused") }
        fn arrow_on_button(&mut self, _: Position, _: u32) -> Result<bool> { bail!("unused") }
        fn random_float(&mut self) -> Result<f32> { bail!("unused") }
        fn random_below(&mut self, bound: i32) -> Result<i32> {
            let (expected, value) = self.draws.pop_front().expect("one more draw than expected");
            assert_eq!(bound, expected);
            Ok(value)
        }
        fn local_brightness(&mut self, _: Position) -> Result<i32> { Ok(self.light) }
        fn schedule_water(&mut self, _: Position) -> Result<()> { Ok(()) }
    }
    const AT: Position = (0, 63, 0);
    fn ice(age: u32) -> u32 { block_named("minecraft:frosted_ice").unwrap() + age }
    /// The ice at `AT` with its first neighbours, after one scheduled tick.
    fn ticked(age: u32, neighbors: &[u32], light: i32, draws: &[(i32, i32)]) -> Level {
        let mut level = Level { light, draws: draws.iter().copied().collect(), ..Level::default() };
        level.blocks.insert(AT, ice(age));
        for (direction, age) in DIRECTIONS.into_iter().zip(neighbors) { level.blocks.insert(step(AT, direction), ice(*age)); }
        redstone::scheduled_tick(&mut RedstoneRuntime::new(), &mut level, AT, 0).unwrap();
        assert!(level.draws.is_empty(), "{:?}", level.draws);
        level
    }

    #[test]
    fn ice_grows_older_in_light_and_waits_again() {
        // Three draws: the chance, the wait of the new state, and the wait that
        // the queue ignores because the block already has one.
        let level = ticked(0, &[], 15, &[(3, 1), (61, 7), (21, 3)]);
        assert_eq!((level.blocks[&AT], level.ticks), (ice(1), vec![(AT, 67)]));
        // Four neighbours protect it unless the draw is zero.
        let level = ticked(0, &[0; 4], 15, &[(3, 1), (21, 20)]);
        assert_eq!((level.blocks[&AT], level.ticks), (ice(0), vec![(AT, 40)]));
        assert_eq!(ticked(0, &[0; 4], 15, &[(3, 0), (61, 0), (21, 0)]).blocks[&AT], ice(1));
    }

    #[test]
    fn older_ice_melts_in_less_light() {
        // Frosted ice takes one light: 11 - age - 1.
        for (age, light) in [(0, 10), (1, 9), (2, 8), (3, 7)] {
            assert_eq!(ticked(age, &[], light, &[(3, 0), (21, 0)]).blocks[&AT], ice(age), "age {age}");
        }
        assert_eq!(ticked(2, &[], 9, &[(3, 0), (61, 0), (21, 0)]).blocks[&AT], ice(3));
        assert_eq!(ticked(3, &[], 8, &[(3, 0)]).blocks[&AT], block_named("minecraft:water").unwrap());
    }

    #[test]
    fn frosted_ice_has_no_random_ticks() {
        for age in 0..4 { assert!(!crate::random_block_ticks::is_randomly_ticking_block(ice(age)).unwrap()); }
    }

    #[test]
    fn melting_ice_takes_its_lonely_neighbors_along() {
        let water = block_named("minecraft:water").unwrap();
        let level = ticked(3, &[0, 0], 15, &[(3, 0)]);
        assert!(level.blocks.values().all(|state| *state == water), "{:?}", level.blocks);
        assert!(level.ticks.is_empty());

        // A neighbour that touches two others stays, and grows older.
        let mut level = Level { light: 15, draws: [(3, 0), (61, 0), (21, 0)].into(), ..Level::default() };
        let north = step(AT, Direction::North);
        let held = [step(north, Direction::Up), step(north, Direction::Down)];
        for at in [north, held[0], held[1]] { level.blocks.insert(at, ice(0)); }
        level.blocks.insert(AT, ice(3));
        redstone::scheduled_tick(&mut RedstoneRuntime::new(), &mut level, AT, 0).unwrap();
        assert_eq!((level.blocks[&AT], level.blocks[&north], level.blocks[&held[0]]), (water, ice(1), ice(0)));
        assert_eq!(level.ticks, [(north, 60)]);
    }

    #[test]
    fn ice_that_cannot_change_yet_is_ticked_again() {
        for age in [0, 3] {
            let mut level = Level { light: 15, refuse: true, draws: [(3, 0), (21, 5)].into(), ..Level::default() };
            level.blocks.insert(AT, ice(age));
            redstone::scheduled_tick(&mut RedstoneRuntime::new(), &mut level, AT, 0).unwrap();
            assert_eq!((level.blocks[&AT], level.ticks), (ice(age), vec![(AT, 25)]));
        }
    }
}
