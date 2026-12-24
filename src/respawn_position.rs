// SPDX-License-Identifier: GPL-2.0-only
//! The overworld position of a player without a usable bed or anchor:
//! `ServerPlayer.adjustSpawnLocation` and `PlayerRespawnLogic.getOverworldRespawnPos`.
//!
//! The heightmaps are read back from the column's blocks. The collision test covers blocks
//! only: solid entities (boats, shulkers) and the world border shape are not consulted.
use crate::{
    fluid_physics::FluidState,
    geometry::{Aabb, Axis, BlockEntityShape, EntityCollisionContext, Vec3, VoxelShape},
    lighting::state_properties,
    player_physics::{collision_block_range, player_dimensions},
    runtime_collision::{state_collision_shape, state_collision_shape_local},
};
use anyhow::{ensure, Result};

type Position = (i32, i32, i32);

/// The overworld blocks. Only positions inside the build height are requested.
pub trait RespawnWorld {
    fn block(&mut self, x: i32, y: i32, z: i32) -> Result<u32>;
    fn min_y(&self) -> i32;
    /// The last buildable block, `getMaxBuildHeight() - 1`.
    fn max_y(&self) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RespawnFacts {
    /// `Level.getSharedSpawnPos`.
    pub spawn: [i32; 3],
    /// The `spawnRadius` game rule.
    pub spawn_radius: i32,
    /// `WorldBorder.getDistanceToBorder` at the integer spawn X and Z.
    pub distance_to_border: f64,
    /// The server's default game type is adventure, which disables the search.
    pub adventure_default: bool,
}

/// `Level.getBlockState`: void air outside the build height.
fn block(world: &mut impl RespawnWorld, (x, y, z): Position) -> Result<u32> {
    if (world.min_y()..=world.max_y()).contains(&y) {
        world.block(x, y, z)
    } else {
        Ok(0)
    }
}

/// `Block.isFaceFull(state.getCollisionShape(level, pos), Direction.UP)`. The infinite bottom is
/// `CollisionContext.empty()`, which is above every scaffolding.
fn full_top(state: u32, position: Position) -> Result<bool> {
    let context = EntityCollisionContext {
        bottom_y: f64::INFINITY,
        descending: false,
        fall_distance: 0.,
        is_falling_block: false,
        can_walk_on_powder_snow: false,
    };
    let shape = state_collision_shape_local(state, position, context, BlockEntityShape::Absent)?;
    let unit = |axis| {
        let planes = shape.coordinates(axis);
        planes[0].abs() < 1e-7 && (planes[planes.len() - 1] - 1.).abs() < 1e-7
    };
    if shape.is_empty() || !unit(Axis::X) || !unit(Axis::Z) {
        return Ok(false);
    }
    // VoxelShape.calculateFace slices the grid at 0.9999999.
    let above = shape.coordinates(Axis::Y).partition_point(|plane| *plane <= 0.9999999);
    let [_, height, depth] = shape.dimensions();
    Ok((1..=height).contains(&above)
        && shape.occupied().chunks_exact(height * depth).all(|slab| {
            slab[(above - 1) * depth..above * depth].iter().all(|full| *full)
        }))
}

/// `PlayerRespawnLogic.getOverworldRespawnPos` of a dimension without a ceiling.
fn overworld_respawn_pos(world: &mut impl RespawnWorld, x: i32, z: i32) -> Result<Option<Position>> {
    // MOTION_BLOCKING is the first block from the top that blocks motion or holds a fluid.
    let mut surface = world.max_y();
    let mut covered = false;
    let top = loop {
        if surface < world.min_y() {
            return Ok(None);
        }
        let state = block(world, (x, surface, z))?;
        let properties = state_properties(state)?;
        if properties.blocks_motion() || !FluidState::from_block(state)?.is_empty() {
            break properties;
        }
        covered |= !properties.is_air();
        surface -= 1;
    };
    // WORLD_SURFACE is not above MOTION_BLOCKING, but is above OCEAN_FLOOR: open liquid.
    if !covered && !top.blocks_motion() {
        return Ok(None);
    }
    for y in (world.min_y()..=surface + 1).rev() {
        let state = block(world, (x, y, z))?;
        if !FluidState::from_block(state)?.is_empty() {
            break;
        }
        if full_top(state, (x, y, z))? {
            return Ok(Some((x, y + 1, z)));
        }
    }
    Ok(None)
}

/// `Vec3.atBottomCenterOf`.
fn bottom_center((x, y, z): Position) -> Vec3 {
    Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5)
}

/// The block part of `CollisionGetter.noCollision` for the standing player box. `bottom_y` is the
/// Y of the asking player, not of the tested position.
fn no_collision(world: &mut impl RespawnWorld, position: Position, bottom_y: f64) -> Result<bool> {
    let dimensions = player_dimensions(0, 1.)?;
    let bounds = Aabb::player(Vec3::ZERO, dimensions.width, dimensions.height).moved(bottom_center(position));
    let context = EntityCollisionContext {
        bottom_y,
        descending: false,
        fall_distance: 0.,
        is_falling_block: false,
        can_walk_on_powder_snow: false,
    };
    let range = collision_block_range(bounds);
    let entity_shape = VoxelShape::from_aabb(bounds);
    for z in range.min.2..=range.max.2 {
        for y in range.min.1..=range.max.1 {
            for x in range.min.0..=range.max.0 {
                let p = (x, y, z);
                let state = block(world, p)?;
                if !range.includes(p, state)? {
                    continue;
                }
                let (shape, canonical) = state_collision_shape(state, p, context, BlockEntityShape::Absent)?;
                let hit = if canonical {
                    bounds.intersects(&Aabb::unit_block(x, y, z))
                } else {
                    shape.intersects_shape(&entity_shape)
                };
                if hit {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// `ServerPlayer.getCoprime`.
fn coprime(count: i32) -> i32 {
    if count <= 16 { count - 1 } else { 17 }
}

/// `ServerPlayer.adjustSpawnLocation(...).getBottomCenter()` for the overworld. `next_int` is
/// `RandomSource.nextInt(bound)` of a new source; it is called once, and never for an adventure
/// server.
pub fn respawn_position(
    world: &mut impl RespawnWorld,
    facts: &RespawnFacts,
    mut next_int: impl FnMut(i32) -> Result<i32>,
) -> Result<[f64; 3]> {
    let spawn = (facts.spawn[0], facts.spawn[1], facts.spawn[2]);
    // The Player constructor stands one block above the shared spawn.
    let bottom_y = f64::from(spawn.1) + 1.;
    let result = |position| {
        let Vec3 { x, y, z } = bottom_center(position);
        [x, y, z]
    };
    if !facts.adventure_default {
        let border = facts.distance_to_border.floor() as i32;
        let mut radius = facts.spawn_radius.max(0).min(border);
        if border <= 1 {
            radius = 1;
        }
        let width = radius.wrapping_mul(2).wrapping_add(1);
        let count = i32::try_from(i64::from(width) * i64::from(width)).unwrap_or(i32::MAX);
        let step = coprime(count);
        let start = next_int(count)?;
        ensure!((0..count).contains(&start), "random respawn start is out of range");
        for i in 0..count {
            // Java int arithmetic, which wraps for a huge radius.
            let cell = start.wrapping_add(step.wrapping_mul(i)) % count;
            let x = spawn.0.wrapping_add(cell % width).wrapping_sub(radius);
            let z = spawn.2.wrapping_add(cell / width).wrapping_sub(radius);
            if let Some(position) = overworld_respawn_pos(world, x, z)? {
                if no_collision(world, position, bottom_y)? {
                    return Ok(result(position));
                }
            }
        }
    }
    let (x, mut y, z) = spawn;
    while y < world.max_y() && !no_collision(world, (x, y, z), bottom_y)? {
        y += 1;
    }
    while y > world.min_y() + 1 && no_collision(world, (x, y - 1, z), bottom_y)? {
        y -= 1;
    }
    Ok(result((x, y, z)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placement::{block_named, canonical_placement_catalog, PlacementWorld};
    use std::collections::BTreeMap;

    /// Layers by height with single blocks on top of them.
    struct TestWorld {
        layers: Vec<(i32, u32)>,
        blocks: BTreeMap<Position, u32>,
    }
    impl TestWorld {
        /// Stone up to and including Y 63.
        fn flat() -> Self {
            Self { layers: vec![(63, named("stone"))], blocks: BTreeMap::new() }
        }
        fn with(mut self, position: Position, state: u32) -> Self {
            self.blocks.insert(position, state);
            self
        }
    }
    impl RespawnWorld for TestWorld {
        fn block(&mut self, x: i32, y: i32, z: i32) -> Result<u32> {
            ensure!((-64..=319).contains(&y), "block outside the build height");
            let layer = || self.layers.iter().find(|(top, _)| y <= *top).map_or(0, |(_, state)| *state);
            Ok(self.blocks.get(&(x, y, z)).copied().unwrap_or_else(layer))
        }
        fn min_y(&self) -> i32 {
            -64
        }
        fn max_y(&self) -> i32 {
            319
        }
    }
    fn named(name: &str) -> u32 {
        block_named(&format!("minecraft:{name}")).unwrap()
    }
    fn facts(spawn: [i32; 3], spawn_radius: i32) -> RespawnFacts {
        RespawnFacts { spawn, spawn_radius, distance_to_border: 29_999_984., adventure_default: false }
    }
    /// The result and the bounds of the random calls.
    fn run(world: &mut TestWorld, facts: &RespawnFacts, start: i32) -> ([f64; 3], Vec<i32>) {
        let mut bounds = vec![];
        let position = respawn_position(world, facts, |bound| {
            bounds.push(bound);
            Ok(start)
        })
        .unwrap();
        (position, bounds)
    }

    #[test]
    fn flat_ground_uses_the_random_cell() {
        // 21 * 21 cells; 220 is the centre and 0 the north-west corner.
        for (start, x, z) in [(220, 100.5, -7.5), (0, 90.5, -17.5), (22, 91.5, -16.5), (440, 110.5, 2.5)] {
            let found = run(&mut TestWorld::flat(), &facts([100, 70, -8], 10), start);
            assert_eq!(found, ([x, 64., z], vec![441]));
        }
    }

    #[test]
    fn steps_are_coprime_and_skip_unusable_columns() {
        assert_eq!([1, 9, 16, 17, 25].map(coprime), [0, 8, 15, 17, 17]);
        let water = named("water");
        // Radius 1: 9 cells, step 8, so the search goes 4, 3, 2.
        let mut world = TestWorld::flat().with((0, 64, 0), water).with((-1, 64, 0), water);
        assert_eq!(run(&mut world, &facts([0, 64, 0], 1), 4), ([1.5, 64., -0.5], vec![9]));
        // Radius 2: 25 cells, step 17, so 12 is followed by 29 % 25 = 4.
        let mut world = TestWorld::flat().with((0, 64, 0), water);
        assert_eq!(run(&mut world, &facts([0, 64, 0], 2), 12), ([2.5, 64., -1.5], vec![25]));
        // Radius 0: one cell with step 0.
        assert_eq!(run(&mut TestWorld::flat(), &facts([0, 80, 0], -3), 0), ([0.5, 64., 0.5], vec![1]));
    }

    #[test]
    fn water_everywhere_falls_back_to_the_shared_spawn() {
        let mut world = TestWorld::flat();
        world.layers.push((70, named("water")));
        // Water has no collision: down from the spawn to the sea floor.
        assert_eq!(run(&mut world, &facts([3, 71, 3], 2), 7), ([3.5, 64., 3.5], vec![25]));
        // Inside the stone: up until the box is free.
        assert_eq!(run(&mut world, &facts([3, 60, 3], 2), 7), ([3.5, 64., 3.5], vec![25]));
        // No ground at all: down to one above the build floor.
        let mut empty = TestWorld { layers: vec![], blocks: BTreeMap::new() };
        assert_eq!(run(&mut empty, &facts([3, 60, 3], 0), 0).0, [3.5, -63., 3.5]);
        // Stone up to the build limit: the last buildable block.
        let mut full = TestWorld { layers: vec![(319, named("stone"))], blocks: BTreeMap::new() };
        let adventure = RespawnFacts { adventure_default: true, ..facts([3, 60, 3], 2) };
        assert_eq!(run(&mut full, &adventure, 0), ([3.5, 319., 3.5], vec![]));
    }

    #[test]
    fn covered_spawn_uses_the_roof_and_the_box_needs_room() {
        // A roof blocks motion, so the position is on top of it.
        let mut world = TestWorld::flat().with((0, 70, 0), named("stone"));
        assert_eq!(run(&mut world, &facts([0, 64, 0], 0), 0).0, [0.5, 71., 0.5]);
        // A torch on the roof is only in WORLD_SURFACE.
        let mut world = world.with((0, 71, 0), named("torch"));
        assert_eq!(run(&mut world, &facts([0, 64, 0], 0), 0).0, [0.5, 71., 0.5]);
        // A roof without a full top is passed, but the player does not fit below it.
        let mut world = TestWorld::flat().with((0, 65, 0), named("oak_fence"));
        assert_eq!(run(&mut world, &facts([0, 64, 0], 0), 0).0, [0.5, 67., 0.5]);
        // With one more block of room it fits.
        let mut world = TestWorld::flat().with((0, 66, 0), named("oak_fence"));
        assert_eq!(run(&mut world, &facts([0, 80, 0], 0), 0).0, [0.5, 64., 0.5]);
        // Water under a lily pad: the surface is not open liquid, but the walk stops at it.
        let mut world = TestWorld::flat().with((0, 64, 0), named("water")).with((0, 65, 0), named("lily_pad"));
        assert_eq!(overworld_respawn_pos(&mut world, 0, 0).unwrap(), None);
        // The 1.5 blocks of a fence below reach into the box; a fence beside the box does not.
        let mut world = TestWorld::flat().with((0, 63, 0), named("oak_fence")).with((1, 64, 0), named("oak_fence"));
        assert!(!no_collision(&mut world, (0, 64, 0), 65.).unwrap());
        assert!(no_collision(&mut world, (0, 64, 1), 65.).unwrap());
    }

    #[test]
    fn border_shrinks_the_radius() {
        for (distance, start, position, bound) in [
            (3.9, 0, [-2.5, 64., -2.5], 49),
            (1.9, 0, [-0.5, 64., -0.5], 9),
            (-5., 8, [1.5, 64., 1.5], 9),
        ] {
            let facts = RespawnFacts { distance_to_border: distance, ..facts([0, 64, 0], 10) };
            assert_eq!(run(&mut TestWorld::flat(), &facts, start), (position, vec![bound]));
        }
    }

    #[test]
    fn adventure_never_searches_and_bad_random_values_fail() {
        let adventure = RespawnFacts { adventure_default: true, ..facts([5, 90, 5], 10) };
        assert_eq!(run(&mut TestWorld::flat(), &adventure, 0), ([5.5, 64., 5.5], vec![]));
        assert!(respawn_position(&mut TestWorld::flat(), &facts([0, 64, 0], 1), |bound| Ok(bound)).is_err());
    }

    #[test]
    fn full_tops_match_the_captured_collision_faces() {
        let mut full = 0;
        for state in 0..canonical_placement_catalog().state_count() as u32 {
            let mut world = move |_| Ok(state);
            // The capture has no answer for the animated shulker boxes and moving pistons.
            let Ok(expected) = world.collision_face_full((0, 0, 0), crate::geometry::Direction::Up) else { continue };
            assert_eq!(full_top(state, (0, 0, 0)).unwrap(), expected, "state {state}");
            full += u32::from(expected);
        }
        assert!(full > 1000);
        assert!(full_top(named("shulker_box"), (0, 0, 0)).unwrap());
        assert!(!full_top(named("moving_piston"), (0, 0, 0)).unwrap());
    }
}
