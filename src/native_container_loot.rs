//! Unresolved container loot tables and the item-component transfer of the owned
//! block entities (`RandomizableContainer`, `BlockEntity.applyComponents`/`collectComponents`).
use super::{
    container_kind, furnace_kind, furnace_name, BlockPosition, ContainerImage, ContainerKey,
    ContainerRemovalSnapshot, FurnaceImage, FurnaceRemovalSnapshot, NativeBlockEntities,
};
use crate::{
    components::java::{numeric_as_long, resource_location},
    inventory::{Component, ItemStack},
    item_nbt,
    loot::{
        self,
        context::CHEST,
        entry::EMPTY_TABLE,
        sequences::{RandomSequences, RollRandom},
        vanilla::vanilla,
        LootBlockEntity, LootContext, LootEntity, LootError, LootLevel, LootParams,
    },
    nbt::{NbtRoot, Tag},
    protocol::{Reader, Writer},
    random::LegacyRandomSource,
    world_interactions::{InteractionEvent, InteractionPlan},
};
use anyhow::{bail, ensure, Context, Result};

const CUSTOM_NAME: i32 = 5;
const BLOCK_ENTITY_DATA: i32 = 39;
const CONTAINER: i32 = 52;
const BLOCK_STATE: i32 = 53;
const LOCK: i32 = 55;
const CONTAINER_LOOT: i32 = 56;

/// `RandomizableContainer.tryLoadLootTable`: only a String `LootTable` and a Long seed count, and
/// a table replaces `Items`. The members move out of `tag`.
pub(super) fn take_loot_table(tag: &mut Tag) -> Result<Option<(String, i64)>> {
    let Some(Tag::String(name)) = tag.get("LootTable") else {
        return Ok(None);
    };
    let table = name
        .as_str()
        .and_then(resource_location)
        .context("container LootTable is not a resource location")?;
    let seed = match tag.get("LootTableSeed") {
        Some(Tag::Long(seed)) => *seed,
        _ => 0,
    };
    if let Tag::Compound(values) = tag {
        values.retain(|(name, _)| {
            !matches!(
                name.as_str(),
                Some("LootTable" | "LootTableSeed" | "Items")
            )
        });
    }
    Ok(Some((table, seed)))
}
/// Move a table found in retained NBT into its owned fields, so that it cannot return after an unpack.
pub(super) fn adopt_loot_table(image: &mut ContainerImage) -> Result<()> {
    if let Some(raw) = &image.retained_nbt {
        let mut root = NbtRoot::decode(raw)?;
        if let Some((table, seed)) = take_loot_table(&mut root.tag)? {
            image.retained_nbt = Some(root.encode()?);
            if image.loot_table.is_none() {
                (image.loot_table, image.loot_table_seed) = (Some(table), seed);
            }
        }
    }
    match &image.loot_table {
        Some(table) => ensure!(
            resource_location(table).as_deref() == Some(table),
            "container loot table is not a canonical resource location"
        ),
        None => image.loot_table_seed = 0,
    }
    Ok(())
}

/// The player whose `createMenu` unpacks a container: `THIS_ENTITY` and the roll's luck.
#[derive(Clone, Copy)]
pub struct ContainerOpener<'a> {
    pub entity: &'a dyn LootEntity,
    pub luck: f32,
}
/// Other level facts outside the captured defaults answer `Unsupported`, which refuses the unpack.
struct UnownedLevelFacts;
impl LootLevel for UnownedLevelFacts {
    /// The native world generates no structures, so the search finds nothing and
    /// the plain map stays. Structure generation needs the real search here.
    #[allow(clippy::too_many_arguments)]
    fn exploration_map(
        &self,
        _origin: [f64; 3],
        _destination: &str,
        _decoration: &str,
        _zoom: i32,
        _search_radius: i32,
        _skip_known_structures: bool,
        stack: ItemStack,
    ) -> crate::loot::Result<ItemStack> {
        Ok(stack)
    }
}

impl NativeBlockEntities {
    pub fn has_unresolved_loot(&self, key: &ContainerKey) -> Result<bool> {
        for p in &key.0 {
            if self.entry(*p)?.image.loot_table.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// `RandomizableContainer.unpackLootTable`: clear the table, then `LootTable.fill` the 27 slots.
    /// Returns whether there was a table. An error leaves every argument unchanged.
    pub fn unpack_loot_table(
        &mut self,
        p: BlockPosition,
        opener: Option<ContainerOpener<'_>>,
        sequences: &mut Option<RandomSequences>,
        level_random: &mut LegacyRandomSource,
    ) -> Result<bool> {
        let image = &self.entry(p)?.image;
        let Some(name) = &image.loot_table else {
            return Ok(false);
        };
        let seed = image.loot_table_seed;
        ensure!(
            seed != 0 || sequences.is_some(),
            "container loot table {name} without a seed requires the world's random sequences"
        );
        let table = vanilla().get(name).unwrap_or(&EMPTY_TABLE);
        let params = LootParams {
            origin: Some([p.0, p.1, p.2].map(|v| f64::from(v) + 0.5)),
            this_entity: opener.map(|o| o.entity),
            luck: opener.map_or(0., |o| o.luck),
            ..LootParams::default()
        };
        params.validate(&CHEST)?;
        let mut slots = image.slots.clone();
        let mut next_sequences = sequences.clone();
        let mut next_random = level_random.clone();
        {
            // A non-zero seed selects its own source, so the absent-owner placeholder is never read.
            let mut unread = RandomSequences::new(0);
            let mut random = RollRandom::select(
                seed,
                table.random_sequence.as_deref(),
                next_sequences.as_mut().unwrap_or(&mut unread),
                &mut next_random,
            );
            let level = UnownedLevelFacts;
            let mut context = LootContext::new(params, &mut random, &level, vanilla());
            table
                .fill(&mut context, &mut slots)
                .with_context(|| format!("container loot table {name}"))?;
        }
        for stack in &slots {
            stack.encode_canonical()?;
        }
        let image = &mut self
            .entries
            .get_mut(&p)
            .expect("read container owner")
            .image;
        image.slots = slots;
        image.loot_table = None;
        image.loot_table_seed = 0;
        *sequences = next_sequences;
        *level_random = next_random;
        Ok(true)
    }
    /// Install the components of the block item that created the block entity at `placed.position`.
    pub fn apply_placed_components(&mut self, placed: &PlacedComponents) -> Result<()> {
        let p = placed.position;
        if furnace_kind(placed.state).is_some() {
            self.furnace_validate_at(p, placed.state)?;
            let image = &mut self.furnace_entry_mut(p)?.image;
            image.furnace_state.slots.clone_from_slice(&placed.items);
            image.custom_name.clone_from(&placed.custom_name);
            image.retained_nbt.clone_from(&placed.retained_nbt);
        } else {
            self.validate_at(p, placed.state)?;
            let image = &mut self.entries.get_mut(&p).expect("validated owner").image;
            image.slots.clone_from(&placed.items);
            image.custom_name.clone_from(&placed.custom_name);
            image.retained_nbt.clone_from(&placed.retained_nbt);
            (image.loot_table, image.loot_table_seed) = placed
                .loot
                .clone()
                .map_or((None, 0), |(table, seed)| (Some(table), seed));
        }
        Ok(())
    }
}

/// What `BlockItem.updateBlockEntityComponents` moves from the placed stack into a new container
/// or furnace, read and checked before the block is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedComponents {
    position: BlockPosition,
    state: u32,
    custom_name: Option<Vec<u8>>,
    items: Vec<ItemStack>,
    loot: Option<(String, i64)>,
    /// Components without a field of their own, in the `components` member Java saves them in.
    retained_nbt: Option<Vec<u8>>,
}
impl PlacedComponents {
    pub fn position(&self) -> BlockPosition {
        self.position
    }
    pub fn state(&self) -> u32 {
        self.state
    }
    /// `None` when the plan creates no owned block entity or the stack leaves it at its defaults.
    /// An error names a component this block entity cannot take over.
    pub fn for_plan(stack: &ItemStack, plan: &InteractionPlan) -> Result<Option<Self>> {
        let created = plan.events.iter().find_map(|event| match event {
            InteractionEvent::CreateBlockEntity(created) => Some(created),
            _ => None,
        });
        match created {
            Some(created) => Self::from_stack(stack, created.position, created.state),
            None => Ok(None),
        }
    }
    pub fn from_stack(
        stack: &ItemStack,
        position: BlockPosition,
        state: u32,
    ) -> Result<Option<Self>> {
        let randomizable = container_kind(state).is_some();
        let size = match (randomizable, furnace_kind(state)) {
            (true, _) => 27,
            (false, Some(_)) => 3,
            _ => return Ok(None),
        };
        let anonymous = |id: i32| -> Result<Option<Tag>> {
            stack
                .effective_component_bytes(id)
                .map(Tag::decode_anonymous)
                .transpose()
        };
        match anonymous(BLOCK_ENTITY_DATA)? {
            None => {}
            Some(Tag::Compound(values)) if values.is_empty() => {}
            _ => bail!("placing a container with block_entity_data requires its NBT import"),
        }
        match anonymous(LOCK)? {
            None => {}
            Some(Tag::String(lock)) if lock.as_str() == Some("") => {}
            _ => bail!("placing a locked container requires the lock owner"),
        }
        if let Some(bytes) = stack.effective_component_bytes(BLOCK_STATE) {
            ensure!(
                Reader::new(bytes).varint()? == 0,
                "placing a container with block_state properties requires their state update"
            );
        }
        let custom_name = stack
            .effective_component_bytes(CUSTOM_NAME)
            .map(|wire| -> Result<_> {
                let name = item_nbt::text_component_from_wire(wire)?;
                item_nbt::text_component_to_wire(&name)?;
                name.encode_anonymous()
            })
            .transpose()?;
        let mut items = stack
            .effective_component_bytes(CONTAINER)
            .map(read_container)
            .transpose()?
            .unwrap_or_default();
        items.resize(size, ItemStack::empty());
        let loot = match anonymous(CONTAINER_LOOT)? {
            Some(tag) if randomizable => {
                let Some(Tag::String(table)) = tag.get("loot_table") else {
                    bail!("container_loot has no loot table")
                };
                let table = table
                    .as_str()
                    .and_then(resource_location)
                    .context("container_loot table is not a resource location")?;
                let seed = tag
                    .get("seed")
                    .map(|seed| numeric_as_long(seed).context("container_loot seed is not a number"))
                    .transpose()?;
                Some((table, seed.unwrap_or(0)))
            }
            _ => None,
        };
        let mut rest = stack.clone();
        rest.count = 1;
        rest.removed_components.clear();
        rest.components.retain(|component| {
            !matches!(
                component.type_id,
                CUSTOM_NAME | BLOCK_ENTITY_DATA | CONTAINER | LOCK
            ) && !(randomizable && component.type_id == CONTAINER_LOOT)
        });
        let retained_nbt = item_nbt::encode_item_stack(&rest, None)?
            .get("components")
            .map(|components| {
                NbtRoot {
                    name: "".into(),
                    tag: Tag::Compound(vec![("components".into(), components.clone())]),
                }
                .encode()
            })
            .transpose()?;
        let placed = Self {
            position,
            state,
            custom_name,
            items,
            loot,
            retained_nbt,
        };
        let plain = placed.custom_name.is_none()
            && placed.items.iter().all(ItemStack::is_empty)
            && placed.loot.is_none()
            && placed.retained_nbt.is_none();
        Ok((!plain).then_some(placed))
    }
}
/// `ItemContainerContents.STREAM_CODEC`.
fn read_container(bytes: &[u8]) -> Result<Vec<ItemStack>> {
    let mut reader = Reader::new(bytes);
    let count = reader.varint()?;
    ensure!((0..=256).contains(&count), "container exceeds 256 items");
    let mut items = Vec::new();
    for _ in 0..count {
        let (stack, used) = ItemStack::decode(reader.remaining())?;
        reader.bytes(used)?;
        items.push(if stack.is_empty() {
            ItemStack::empty()
        } else {
            stack
        });
    }
    reader.finish()?;
    Ok(items)
}

/// `BlockEntity.collectComponents` over `BaseContainerBlockEntity.collectImplicitComponents`.
fn collect_components(
    block: &str,
    retained_nbt: &Option<Vec<u8>>,
    custom_name: &Option<Vec<u8>>,
    lock: &str,
    slots: &[ItemStack],
    loot: Option<(&str, i64)>,
) -> Result<Vec<Component>> {
    let mut out = Vec::new();
    if let Some(raw) = retained_nbt {
        if let Some(components) = NbtRoot::decode(raw)?.tag.get("components") {
            out = item_nbt::decode_item_stack(&Tag::Compound(vec![
                ("id".into(), Tag::String(block.into())),
                ("count".into(), Tag::Int(1)),
                ("components".into(), components.clone()),
            ]))?
            .components;
        }
    }
    let mut set = |type_id: i32, data: Option<Vec<u8>>| {
        out.retain(|component| component.type_id != type_id);
        out.extend(data.map(|data| Component { type_id, data }));
    };
    set(CUSTOM_NAME, name_wire(custom_name)?);
    if !lock.is_empty() {
        let lock = Tag::String(lock.into()).encode_network_anonymous()?;
        set(LOCK, Some(lock));
    }
    let size = slots.iter().rposition(|s| !s.is_empty()).map_or(0, |i| i + 1);
    let mut contents = Writer::new();
    contents.varint(size as i32);
    for stack in &slots[..size] {
        contents.raw(&stack.encode_canonical()?);
    }
    set(CONTAINER, Some(contents.into_inner()));
    if let Some((table, seed)) = loot {
        let mut values = vec![("loot_table".into(), Tag::String(table.into()))];
        if seed != 0 {
            values.push(("seed".into(), Tag::Long(seed)));
        }
        let loot = Tag::Compound(values).encode_network_anonymous()?;
        set(CONTAINER_LOOT, Some(loot));
    }
    Ok(out)
}
fn name_wire(custom_name: &Option<Vec<u8>>) -> Result<Option<Vec<u8>>> {
    custom_name
        .as_deref()
        .map(|name| item_nbt::text_component_to_wire(&Tag::decode_anonymous(name)?))
        .transpose()
}
fn host(error: anyhow::Error) -> LootError {
    LootError::Host(format!("{error:#}"))
}

impl LootBlockEntity for ContainerImage {
    fn collect_components(&self) -> loot::Result<Vec<Component>> {
        let loot = self.loot_table.as_deref().map(|t| (t, self.loot_table_seed));
        collect_components(self.kind.name(), &self.retained_nbt, &self.custom_name, &self.lock, &self.slots, loot)
            .map_err(host)
    }
    fn nameable_custom_name_nbt(&self) -> loot::Result<Option<Option<Vec<u8>>>> {
        name_wire(&self.custom_name).map(Some).map_err(host)
    }
}
impl LootBlockEntity for FurnaceImage {
    fn collect_components(&self) -> loot::Result<Vec<Component>> {
        let state = &self.furnace_state;
        collect_components(furnace_name(state.kind), &self.retained_nbt, &self.custom_name, &self.lock, &state.slots, None)
            .map_err(host)
    }
    fn nameable_custom_name_nbt(&self) -> loot::Result<Option<Option<Vec<u8>>>> {
        name_wire(&self.custom_name).map(Some).map_err(host)
    }
}
/// A block's own loot rolls after `onRemove`, which has unpacked and emptied the removed container:
/// a snapshot reports the object in that state, never the contents that were already dropped.
impl LootBlockEntity for ContainerRemovalSnapshot {
    fn collect_components(&self) -> loot::Result<Vec<Component>> {
        let mut emptied = self.image().clone();
        emptied.slots.fill(ItemStack::empty());
        emptied.loot_table = None;
        emptied.collect_components()
    }
    fn nameable_custom_name_nbt(&self) -> loot::Result<Option<Option<Vec<u8>>>> {
        self.image().nameable_custom_name_nbt()
    }
}
impl LootBlockEntity for FurnaceRemovalSnapshot {
    fn collect_components(&self) -> loot::Result<Vec<Component>> {
        let mut emptied = self.image().clone();
        emptied.furnace_state.slots.fill(ItemStack::empty());
        emptied.collect_components()
    }
    fn nameable_custom_name_nbt(&self) -> loot::Result<Option<Option<Vec<u8>>>> {
        self.image().nameable_custom_name_nbt()
    }
}
#[cfg(test)]
#[path = "native_container_loot_tests.rs"]
mod tests;
