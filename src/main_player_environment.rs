// SPDX-License-Identifier: GPL-2.0-only
//! Suffocation and the world border: the two damage checks of
//! `LivingEntity.baseTick` that read the level.
use super::*;
use mc121_rust::{
    entity_state::{java_floor, EntityPhysicalState},
    geometry::{Axis, BlockEntityShape, Direction, EntityCollisionContext, VoxelShape},
    placement::{in_block_tag, placement_block_name, state_collision_face_full},
    runtime_collision::state_collision_shape,
};

/// `Entity.isInWall`: a block that suffocates touches a flat box at the eyes.
pub(super) fn in_wall(world: &mut WorldBackend, body: &EntityPhysicalState) -> Result<bool> {
    if body.no_physics {
        return Ok(false);
    }
    let half = f64::from(body.width * 0.8) / 2.;
    let eyes = Vec3::new(body.position.x, body.eye_y(), body.position.z);
    let flat = 1.0E-6 / 2.;
    let around = Aabb::new(eyes.x - half, eyes.y - flat, eyes.z - half, eyes.x + half, eyes.y + flat, eyes.z + half);
    for x in java_floor(around.min_x)..=java_floor(around.max_x) {
        for y in java_floor(around.min_y)..=java_floor(around.max_y) {
            for z in java_floor(around.min_z)..=java_floor(around.max_z) {
                let state = world.block(x, y, z)?;
                if !is_suffocating(state)? {
                    continue;
                }
                let context = EntityCollisionContext {
                    bottom_y: body.position.y,
                    fall_distance: body.fall_distance,
                    descending: false,
                    can_walk_on_powder_snow: false,
                    is_falling_block: false,
                };
                let (shape, _) = state_collision_shape(state, (x, y, z), context, BlockEntityShape::Unavailable)?;
                if touches(&shape, around) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// `BlockState.isSuffocating`: by default a block that stops movement and
/// fills its cube. `Blocks` gives some of them another answer.
fn is_suffocating(state: u32) -> Result<bool> {
    let name = placement_block_name(state)?;
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    if matches!(name, "farmland" | "soul_sand" | "dirt_path" | "mud") {
        return Ok(true);
    }
    if name.contains("glass") || name.ends_with("copper_grate") || matches!(name, "mangrove_roots" | "moving_piston")
        || in_block_tag(state, "minecraft:leaves")
        // A closed box fills its cube; an open one has no block entity here.
        || matches!(name, "piston" | "sticky_piston") && inventory::block_state_property(state, "extended").as_deref() == Some("true") {
        return Ok(false);
    }
    if !mc121_rust::lighting::state_properties(state)?.blocks_motion() {
        return Ok(false);
    }
    for face in [Direction::Down, Direction::Up, Direction::North, Direction::South, Direction::West, Direction::East] {
        if !state_collision_face_full(state, face)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `Shapes.joinIsNotEmpty(shape, box, AND)`.
fn touches(shape: &VoxelShape, area: Aabb) -> bool {
    let [xs, ys, zs] = [Axis::X, Axis::Y, Axis::Z].map(|axis| shape.coordinates(axis));
    let overlap = |cells: &[f64], at: usize, min: f64, max: f64| cells[at + 1].min(max) - cells[at].max(min) > 1.0E-7;
    let (height, depth) = (ys.len().saturating_sub(1), zs.len().saturating_sub(1));
    shape.occupied().iter().enumerate().any(|(index, solid)| {
        let (x, y, z) = (index / (height * depth), index / depth % height, index % depth);
        *solid && overlap(xs, x, area.min_x, area.max_x) && overlap(ys, y, area.min_y, area.max_y)
            && overlap(zs, z, area.min_z, area.max_z)
    })
}

/// Damage beyond the safe zone outside the world border.
/// `settings` is the damage per block and the size of the safe zone.
pub(super) fn border_damage(border: CollisionBorder, settings: (f64, f64), at: Vec3) -> Option<f32> {
    let distance = (at.x - border.min_x).min(border.max_x - at.x).min(at.z - border.min_z).min(border.max_z - at.z);
    let beyond = distance + settings.1;
    (beyond < 0. && settings.0 > 0.).then(|| java_floor(-beyond * settings.0).max(1) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_solid_blocks_suffocate() {
        let state = |name: &str| (0..26_684).find(|state| placement_block_name(*state).unwrap() == format!("minecraft:{name}")).unwrap();
        for name in ["stone", "soul_sand", "mud", "farmland", "oak_planks"] {
            assert!(is_suffocating(state(name)).unwrap(), "{name}");
        }
        for name in ["air", "glass", "oak_leaves", "water", "stone_slab", "oak_fence", "torch", "tinted_glass"] {
            assert!(!is_suffocating(state(name)).unwrap(), "{name}");
        }
    }
    #[test]
    fn the_border_hurts_beyond_its_safe_zone() {
        let border = CollisionBorder { min_x: -10., min_z: -10., max_x: 10., max_z: 10. };
        let at = |x| border_damage(border, (0.2, 5.), Vec3::new(x, 0., 0.));
        assert_eq!(at(14.9), None);
        assert_eq!(at(16.), Some(1.));
        assert_eq!(at(35.5), Some(4.));
    }
}
