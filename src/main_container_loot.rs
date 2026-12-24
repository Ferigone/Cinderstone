//! Main's side of `RandomizableContainer.unpackLootTable` and of block-item components.
use super::*;
use mc121_rust::{
    equipment::EquipmentSlot,
    loot::{self, host::EquipmentSlot as LootSlot, sequences::RandomSequences, LootEntity},
    native_block_entities::{ContainerKey, ContainerOpener, PlacedComponents},
};

const LUCK_ATTRIBUTE: u64 = 16;

/// The player facts loot reads that Main owns; every other query keeps its explicit refusal.
pub(super) struct PlayerLoot {
    on_fire: bool,
    equipment: PlayerEquipment,
}
impl PlayerLoot {
    pub(super) fn new(player: &PlayerState, inventory: &inventory::PlayerInventory) -> Result<Self> {
        Ok(Self {
            on_fire: player.metadata.flags & 1 != 0,
            equipment: PlayerEquipment::from_inventory(inventory)?,
        })
    }
    /// `Player.getLuck()` while no worn or held item modifies the attribute.
    fn luck(&self) -> Result<f32> {
        for slot in EquipmentSlot::ALL {
            let Some(value) = self.equipment.get(slot).component_value(12)? else { continue };
            for modifier in value["attributes"].as_array().context("invalid attribute component")? {
                ensure!(modifier["typeId"].as_u64() != Some(LUCK_ATTRIBUTE),
                    "player luck modifiers require their attribute owner");
            }
        }
        Ok(0.)
    }
}
impl LootEntity for PlayerLoot {
    fn type_id(&self) -> loot::Result<String> {
        Ok("minecraft:player".to_owned())
    }
    fn is_on_fire(&self) -> loot::Result<bool> {
        Ok(self.on_fire)
    }
    fn is_living(&self) -> bool {
        true
    }
    fn equipment(&self, slot: LootSlot) -> loot::Result<ItemStack> {
        Ok(self.equipment.get(match slot {
            LootSlot::MainHand => EquipmentSlot::MainHand,
            LootSlot::OffHand => EquipmentSlot::OffHand,
            LootSlot::Feet => EquipmentSlot::Feet,
            LootSlot::Legs => EquipmentSlot::Legs,
            LootSlot::Chest => EquipmentSlot::Chest,
            LootSlot::Head => EquipmentSlot::Head,
            LootSlot::Body => EquipmentSlot::Body,
        }).clone())
    }
}

/// `ServerPlayer.openMenu`'s answer to a spectator whose container still has a loot table.
pub(super) fn spectator_cannot_open() -> Result<Packet> {
    let message = Tag::Compound(vec![
        ("translate".into(), Tag::String("container.spectatorCantOpen".into())),
        ("color".into(), Tag::String("red".into())),
    ]).encode_network_anonymous()?;
    Ok(Packet { id: 0x6c, payload: encoded(|w| { w.raw(&message).bool(true); }) })
}

/// An opened container's unpack on private copies.
pub(super) struct StagedUnpack {
    world: WorldBackend,
    sequences: Option<RandomSequences>,
    random: LegacyRandomSource,
}
impl LivePlayers {
    /// `createMenu`: each half in combiner order, with its own table and seed. `None` when nothing
    /// is unresolved; an error leaves the container, the sequences and Level.random unchanged.
    pub(super) fn stage_container_unpack(
        &mut self, world: &WorldBackend, key: &ContainerKey, player: &PlayerState,
        inventory: &inventory::PlayerInventory,
    ) -> Result<Option<StagedUnpack>> {
        let WorldBackend::Fixture(flat) = world else { bail!("container loot requires its native owner") };
        if !flat.native_block_entities().has_unresolved_loot(key)? { return Ok(None); }
        let entity = PlayerLoot::new(player, inventory)?;
        let opener = ContainerOpener { entity: &entity, luck: entity.luck()? };
        let mut flat = flat.clone();
        let mut sequences = self.random_sequences.clone();
        let mut random = self.item_runtime.world_random_mut().clone();
        for p in &key.0 {
            flat.native_block_entities_mut().unpack_loot_table(*p, Some(opener), &mut sequences, &mut random)?;
        }
        for stack in &flat.native_block_entities().read_slots(key)? {
            main_workstation_components::require_supported_stack(stack)?;
        }
        Ok(Some(StagedUnpack { world: WorldBackend::Fixture(flat), sequences, random }))
    }
    pub(super) fn commit_container_unpack(&mut self, world: &mut WorldBackend, staged: StagedUnpack) -> Result<()> {
        let WorldBackend::Fixture(flat) = &*world else { bail!("container loot requires its native owner") };
        let before = flat.native_block_entities().images();
        self.entity_source.as_mut().context("native container source absent")?
            .observe_owned_container_change(&staged.world, &before)?;
        *world = staged.world;
        self.random_sequences = staged.sequences;
        *self.item_runtime.world_random_mut() = staged.random;
        Ok(())
    }
    /// `BlockItem.updateBlockEntityComponents` after the block itself is written.
    pub(super) fn apply_placed_components(&mut self, world: &mut WorldBackend, placed: &PlacedComponents) -> Result<()> {
        let WorldBackend::Fixture(flat) = &*world else { return Ok(()) };
        let (p, state) = (placed.position(), placed.state());
        if flat.native_block_entities().validate_owned_at(p, state).is_err() { return Ok(()); }
        let containers = flat.native_block_entities().images();
        let furnaces = flat.native_block_entities().furnace_images();
        let certified = self.entity_source.as_ref().is_some_and(|source| source.require_owned_callback_world(world).is_ok());
        let WorldBackend::Fixture(flat) = &mut *world else { unreachable!() };
        flat.native_block_entities_mut().apply_placed_components(placed)?;
        if let Some(source) = self.entity_source.as_mut().filter(|_| certified) {
            if mc121_rust::native_block_entities::furnace_kind(state).is_some() {
                source.observe_owned_furnace_change(world, &furnaces)?;
            } else {
                source.observe_owned_container_change(world, &containers)?;
            }
        }
        Ok(())
    }
}
