//! Native damage phases with mandatory callbacks into the real actor/world.
//!
//! These runners own no actor, equipment, effect map, registry, or RNG. A host
//! must execute each source callback synchronously or return an error.

pub mod reduction;
pub mod totem;
pub mod tracker;
pub mod living_health;
pub mod damage_source;
pub mod attributes;
pub mod damage_types;
pub mod death_message;
pub mod enchantment_effects;
#[cfg(test)]
mod enchantment_owners;
pub mod location_effects;
