use super::*;
use crate::{
    blocks::breaking::harvest::{drop_resources, DropSource},
    inventory::{block_state_with_properties, item_default_block_state},
    loot::enchant::{new_stack, set_component},
    native_block_entities::SavedNativeBlockEntities,
    random::RandomSource as _,
};
use std::collections::BTreeMap;

const AT: BlockPosition = (3, 64, -5);
const DUNGEON: &str = "minecraft:chests/simple_dungeon";

fn state_of(item: &str) -> u32 {
    item_default_block_state(new_stack(item).unwrap().item_id).unwrap()
}
fn placed(item: &str) -> (NativeBlockEntities, u32) {
    let (mut owner, state) = (NativeBlockEntities::default(), state_of(item));
    owner.transition(AT, 0, state).unwrap();
    (owner, state)
}
fn unresolved(table: &str, seed: i64) -> NativeBlockEntities {
    let (mut owner, _) = placed("minecraft:chest");
    let image = &mut owner.entries.get_mut(&AT).unwrap().image;
    image.loot_table = Some(table.to_owned());
    image.loot_table_seed = seed;
    owner
}
fn image(owner: &NativeBlockEntities) -> &ContainerImage {
    &owner.entry(AT).unwrap().image
}
fn wire(tag: Tag) -> Vec<u8> {
    tag.encode_network_anonymous().unwrap()
}
fn restored(owner: &NativeBlockEntities, state: u32) -> NativeBlockEntities {
    let json = serde_json::to_string(&owner.save(0).unwrap()).unwrap();
    let saved: SavedNativeBlockEntities = serde_json::from_str(&json).unwrap();
    let mut next = NativeBlockEntities::default();
    next.restore(saved, |_| state).unwrap();
    next
}

#[test]
fn seeded_unpack_matches_the_original_container_fills() {
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/loot-oracle-vectors.json")).unwrap();
    let mut checked = 0;
    for case in vectors["cases"].as_array().unwrap() {
        if case["t"] != "chests/simple_dungeon" || case["f"] != 27 || case.get("fe").is_some() {
            continue;
        }
        let mut owner = unresolved(DUNGEON, case["s"].as_i64().unwrap());
        let (mut sequences, mut random) = (None, LegacyRandomSource::new(9));
        assert!(owner.unpack_loot_table(AT, None, &mut sequences, &mut random).unwrap());
        let slots = image(&owner)
            .slots
            .iter()
            .map(|s| s.encode().iter().map(|b| format!("{b:02x}")).collect::<String>())
            .collect::<Vec<_>>();
        assert_eq!(slots.join(","), case["r"].as_str().unwrap());
        assert_eq!((&image(&owner).loot_table, image(&owner).loot_table_seed), (&None, 0));
        assert!(sequences.is_none());
        assert_eq!(random.next_i32(), LegacyRandomSource::new(9).next_i32());
        assert!(!owner.unpack_loot_table(AT, None, &mut sequences, &mut random).unwrap());
        checked += 1;
    }
    assert_eq!(checked, 3);
}

#[test]
fn unpack_without_a_seed_advances_only_the_named_sequence() {
    let mut owner = unresolved(DUNGEON, 0);
    let before = image(&owner).clone();
    let mut random = LegacyRandomSource::new(9);
    assert!(owner.unpack_loot_table(AT, None, &mut None, &mut random).is_err());
    assert_eq!(*image(&owner), before);

    let mut expected_sequences = RandomSequences::new(77);
    let mut expected = vec![ItemStack::empty(); 27];
    {
        let mut stream = expected_sequences.get(DUNGEON);
        let params = LootParams { origin: Some([3.5, 64.5, -4.5]), ..LootParams::default() };
        let level = UnownedLevelFacts;
        let mut context = LootContext::new(params, &mut stream, &level, vanilla());
        vanilla().get(DUNGEON).unwrap().fill(&mut context, &mut expected).unwrap();
    }
    let mut sequences = Some(RandomSequences::new(77));
    owner.unpack_loot_table(AT, None, &mut sequences, &mut random).unwrap();
    let sequences = sequences.unwrap();
    assert!(expected.iter().any(|stack| !stack.is_empty()));
    assert_eq!(image(&owner).slots, expected);
    assert!(sequences.is_dirty());
    assert_eq!(sequences.state(DUNGEON), expected_sequences.state(DUNGEON));
    assert_eq!(random.next_i32(), LegacyRandomSource::new(9).next_i32());
}

#[test]
fn an_unknown_table_is_empty_and_shuffles_the_slots_with_the_level_random() {
    let mut owner = unresolved("example:absent", 0);
    let mut sequences = Some(RandomSequences::new(1));
    let mut random = LegacyRandomSource::new(5);
    owner.unpack_loot_table(AT, None, &mut sequences, &mut random).unwrap();
    assert!(image(&owner).loot_table.is_none() && !owner.entry(AT).unwrap().has_items());
    assert!(!sequences.unwrap().is_dirty());
    let mut expected = LegacyRandomSource::new(5);
    for bound in (2..=27).rev() {
        expected.next_bounded_i32(bound).unwrap();
    }
    assert_eq!(random.next_i32(), expected.next_i32());
}

#[test]
fn a_treasure_map_table_keeps_the_plain_map_without_structures() {
    let map = new_stack("minecraft:map").unwrap().item_id;
    let treasure_maps = |table: &str, seed| {
        let mut owner = unresolved(table, seed);
        assert!(owner.unpack_loot_table(AT, None, &mut None, &mut LegacyRandomSource::new(5)).unwrap());
        assert!(image(&owner).loot_table.is_none() && owner.entry(AT).unwrap().has_items());
        // The table names the map although it leads nowhere.
        let name = wire(Tag::Compound(vec![
            ("translate".into(), Tag::String("filled_map.buried_treasure".into())),
        ]));
        image(&owner).slots.iter()
            .filter(|s| s.item_id == map && s.components.iter().any(|c| c.type_id == 6 && c.data == name))
            .map(|s| s.count)
            .sum::<i32>()
    };
    for seed in 1..=20 {
        assert_eq!(treasure_maps("minecraft:chests/shipwreck_map", seed), 1);
    }
    for table in ["minecraft:chests/underwater_ruin_small", "minecraft:chests/underwater_ruin_big"] {
        let found = (1..=20).map(|seed| treasure_maps(table, seed)).sum::<i32>();
        assert!((1..=20).contains(&found), "{table}: {found}");
    }
}

#[test]
fn a_table_replaces_the_items_in_saves_and_nbt() {
    let (plain, state) = placed("minecraft:chest");
    let json = serde_json::to_string(image(&plain)).unwrap();
    assert!(!json.contains("loot_table"), "{json}");

    for seed in [0, -8] {
        let owner = unresolved(DUNGEON, seed);
        assert_eq!(image(&restored(&owner, state)), image(&owner));
        let tag = owner.entry(AT).unwrap().to_nbt().unwrap();
        assert_eq!(tag.get("LootTable"), Some(&Tag::String(DUNGEON.into())));
        assert_eq!(tag.get("LootTableSeed"), (seed != 0).then_some(&Tag::Long(seed)));
        assert!(tag.get("Items").is_none());
        let mut loaded = NativeBlockEntities::default();
        loaded.load_nbt(AT, state, tag).unwrap();
        assert_eq!(image(&loaded).loot_table.as_deref(), Some(DUNGEON));
        assert_eq!(image(&loaded).loot_table_seed, seed);
        // No drops owner has taken the table: an ordinary write cannot lose it.
        assert!(loaded.preflight_transition(AT, state, 0).is_err());
        let removal = loaded.prepare_container_removal(AT, state, 0).unwrap().unwrap();
        loaded.drain_container_removal(&removal).unwrap();
        loaded.preflight_transition(AT, state, 0).unwrap();
    }

    // A table an older build kept in retained NBT moves out of it once and does not return.
    let (mut old, _) = placed("minecraft:chest");
    let retained = Tag::Compound(vec![
        ("LootTable".into(), Tag::String("chests/simple_dungeon".into())),
        ("LootTableSeed".into(), Tag::Long(4)),
        ("extension".into(), Tag::Int(1)),
    ]);
    old.entries.get_mut(&AT).unwrap().image.retained_nbt =
        Some(NbtRoot { name: "".into(), tag: retained }.encode().unwrap());
    let mut owner = restored(&old, state);
    assert_eq!(image(&owner).loot_table.as_deref(), Some(DUNGEON));
    assert_eq!(image(&owner).loot_table_seed, 4);
    owner.unpack_loot_table(AT, None, &mut None, &mut LegacyRandomSource::new(0)).unwrap();
    let owner = restored(&owner, state);
    assert!(image(&owner).loot_table.is_none() && owner.entry(AT).unwrap().has_items());
    assert_eq!(owner.entry(AT).unwrap().to_nbt().unwrap().get("extension"), Some(&Tag::Int(1)));
}

#[test]
fn a_renamed_block_keeps_its_name_through_place_save_and_drop() {
    let name = wire(Tag::Compound(vec![
        ("text".into(), Tag::String("Spare parts".into())),
        ("color".into(), Tag::String("gold".into())),
    ]));
    for item in ["chest", "barrel", "furnace", "blast_furnace", "smoker"] {
        let item = format!("minecraft:{item}");
        let mut stack = new_stack(&item).unwrap();
        let (mut owner, state) = placed(&item);
        assert_eq!(PlacedComponents::from_stack(&stack, AT, state).unwrap(), None);
        set_component(&mut stack, CUSTOM_NAME, name.clone());
        let components = PlacedComponents::from_stack(&stack, AT, state).unwrap().unwrap();
        owner.apply_placed_components(&components).unwrap();
        let owner = restored(&owner, state);
        let container = owner.prepare_container_removal(AT, state, 0).unwrap();
        let furnace = owner.prepare_furnace_removal(AT, state, 0).unwrap();
        let removed: &dyn LootBlockEntity = match (&container, &furnace) {
            (Some(container), None) => container,
            (None, Some(furnace)) => furnace,
            _ => panic!("{item} has no single owner"),
        };
        let collected = removed.collect_components().unwrap();
        assert_eq!(collected.iter().map(|c| c.type_id).collect::<Vec<_>>(), [CUSTOM_NAME, CONTAINER]);
        assert_eq!(collected[1].data, [0]);
        let tool = new_stack("minecraft:iron_pickaxe").unwrap();
        let source = DropSource {
            at: AT, state, tool, block_entity: Some(removed), do_tile_drops: true,
            ..DropSource::default()
        };
        let drops = drop_resources(
            source, &UnownedLevelFacts, &mut LegacyRandomSource::new(1), &mut RandomSequences::new(1),
        ).unwrap();
        assert_eq!(drops.items.len(), 1);
        assert!(drops.items[0].stack.components.iter().any(|c| c.type_id == CUSTOM_NAME));
        assert!(drops.items[0].stack.same_item_same_components(&stack).unwrap());
    }
}

#[test]
fn placing_a_filled_container_item_takes_over_its_contents_and_table() {
    let mut contents = vec![ItemStack::empty(); 30];
    contents[1] = new_stack("minecraft:apple").unwrap();
    contents[29] = new_stack("minecraft:stick").unwrap();
    let mut bytes = Writer::new();
    bytes.varint(30);
    for stack in &contents {
        bytes.raw(&stack.encode());
    }
    let bytes = bytes.into_inner();

    let mut stack = new_stack("minecraft:chest").unwrap();
    set_component(&mut stack, CONTAINER, bytes.clone());
    set_component(&mut stack, CONTAINER_LOOT, wire(Tag::Compound(vec![
        ("loot_table".into(), Tag::String("chests/simple_dungeon".into())),
        ("seed".into(), Tag::Int(31)),
    ])));
    set_component(&mut stack, 0, wire(Tag::Compound(vec![("mark".into(), Tag::Int(7))])));
    let (mut owner, state) = placed("minecraft:chest");
    owner.apply_placed_components(&PlacedComponents::from_stack(&stack, AT, state).unwrap().unwrap()).unwrap();
    let live = image(&owner);
    assert_eq!(live.slots[..], contents[..27]);
    assert_eq!((live.loot_table.as_deref(), live.loot_table_seed), (Some(DUNGEON), 31));
    let collected = live.collect_components().unwrap();
    assert_eq!(collected.iter().map(|c| c.type_id).collect::<Vec<_>>(), [0, CONTAINER, CONTAINER_LOOT]);
    assert_eq!(collected[2].data, wire(Tag::Compound(vec![
        ("loot_table".into(), Tag::String(DUNGEON.into())),
        ("seed".into(), Tag::Long(31)),
    ])));
    owner.unpack_loot_table(AT, None, &mut None, &mut LegacyRandomSource::new(0)).unwrap();
    assert_eq!(image(&owner).slots[1], contents[1], "loot fills only the empty slots");

    let mut stack = new_stack("minecraft:furnace").unwrap();
    set_component(&mut stack, CONTAINER, bytes);
    let (mut owner, state) = placed("minecraft:furnace");
    owner.apply_placed_components(&PlacedComponents::from_stack(&stack, AT, state).unwrap().unwrap()).unwrap();
    let furnace = owner.furnace_entry(AT).unwrap();
    furnace.validate().unwrap();
    assert_eq!(furnace.image.furnace_state.slots[..], contents[..3]);
}

#[test]
fn unsupported_block_item_components_are_named_refusals() {
    let state = block_state_with_properties(
        state_of("minecraft:chest"),
        &BTreeMap::from([("facing".to_owned(), "east".to_owned())]),
    ).unwrap();
    let mut properties = Writer::new();
    properties.varint(1).string("facing").string("west");
    for (id, bytes, reason) in [
        (LOCK, wire(Tag::String("key".into())), "lock"),
        (BLOCK_ENTITY_DATA, wire(Tag::Compound(vec![("id".into(), Tag::String("minecraft:chest".into()))])), "block_entity_data"),
        (BLOCK_STATE, properties.into_inner(), "block_state"),
        (CONTAINER_LOOT, wire(Tag::Compound(vec![("loot_table".into(), Tag::String("No Table".into()))])), "container_loot"),
    ] {
        let mut stack = new_stack("minecraft:chest").unwrap();
        set_component(&mut stack, id, bytes);
        let error = PlacedComponents::from_stack(&stack, AT, state).unwrap_err();
        assert!(format!("{error:#}").contains(reason), "{error:#}");
    }
    let mut stack = new_stack("minecraft:chest").unwrap();
    set_component(&mut stack, LOCK, wire(Tag::String("".into())));
    assert_eq!(PlacedComponents::from_stack(&stack, AT, state).unwrap(), None);
}
