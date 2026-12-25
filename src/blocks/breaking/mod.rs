//! Breaking a block by hand in Java 1.21 (`block_interactions.4`).
//!
//! | Module | Original | Contents |
//! | --- | --- | --- |
//! | [`facts`] | `BlockBehaviour.Properties`, `Block` | hardness, drop tool, loot table, experience |
//! | [`tool`] | `Tool`, `AdventureModePredicate` | tool rules, `can_break` and `can_place_on` |
//! | [`mining`] | `Player.getDestroySpeed`, `getDestroyProgress` | speed and progress per tick |
//! | [`session`] | `ServerPlayerGameMode` | start, stop, abort and delayed destruction |
//! | [`harvest`] | `ItemStack.mineBlock`, `Block.playerDestroy` | wear, statistics, loot, experience |
//!
//! Source: the pinned 1.21 server classes, checked against vectors that the unchanged original
//! classes produced (`fixtures/block-break-*.json`, `tools/block_break_oracle.java`).
//!
//! The library owns no world, entity or random source. A caller passes staged copies of the level
//! random and the loot sequences and installs them when it commits. Removing the block, its
//! neighbour updates and the callbacks listed in [`facts::BlockFacts::overrides`] belong to the
//! caller too; [`harvest`] refuses the ones that would change its own result.

pub mod facts;
pub mod harvest;
pub mod mining;
pub mod session;
pub mod tool;

/// A block position.
pub type BlockPos = (i32, i32, i32);

#[cfg(test)]
mod tests;
