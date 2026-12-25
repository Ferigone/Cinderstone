//! Drops of a whole native server: thrown furnace output, deaths and throws
//! above the build height, and containers that are broken while open.
use super::*;
use mc121_rust::{
    container::{ClickType, ContainerClick},
    entity::PlayerProfile,
    furnace::FurnaceKind,
    player_stats::{StatKey, ITEM_DROPPED},
};

struct TestServer {
    server: Arc<Server>,
    directory: PathBuf,
    events: broadcast::Receiver<PlayerEvent>,
}
impl Drop for TestServer {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.directory); }
}
const PLAYER: i32 = 7;
const GROUND: i32 = 63;
const ADD_ENTITY: i32 = 0x01;
const ADD_ORB: i32 = 0x02;
const REMOVE_ENTITIES: i32 = 0x42;

impl TestServer {
    async fn new(name: &str) -> Self {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let directory = std::env::temp_dir().join(format!("mc121-{name}-{}-{unique}", std::process::id()));
        let server = persistence_smoke::native_server(&directory).await;
        {
            let mut players = server.players.write().unwrap();
            let mut math = LegacyRandomSource::new(1);
            players.math_random = Some(mc121_rust::item_use::JdkMathRandom::fresh().unwrap());
            players.math_random.as_ref().unwrap()
                .with_random(|random| { std::mem::swap(random, &mut math); Ok(()) }).unwrap();
            players.native_difficulty = mc121_rust::survival::Difficulty::from_id(2);
            let falling = main_falling_block_damage::NativeFallingDamageTypes::capture(&server.fixtures).unwrap();
            let powder = main_falling_block_powder::NativeConcretePowderOwner::capture(&server.fixtures).unwrap();
            players.block_runtime.install_falling_owner(falling).unwrap();
            players.block_runtime.install_concrete_powder_owner(powder).unwrap();
            players.world_interactions.block_ticks =
                Some(main_block_ticks::EditBlockTicks::installed(&players.block_runtime).unwrap());
            players.random_sequences = Some(mc121_rust::loot::sequences::RandomSequences::new(0));
        }
        let events = server.entity_events.subscribe();
        Self { server, directory, events }
    }
    /// The parts of an admission which the drops need.
    async fn join(&self, id: i32, gamemode: i32, at: (f64, f64, f64)) {
        let profile = PlayerProfile::offline(&format!("Dropper{id}")).unwrap();
        let uuid = profile.uuid;
        let position = Position { x: at.0, y: at.1, z: at.2, yaw: 0., pitch: 0., on_ground: true };
        let mut player = PlayerState::new(id, profile, position).unwrap();
        player.gamemode = gamemode;
        let mut lifecycle = PlayerLifecycle::new("minecraft:overworld", gamemode).unwrap();
        lifecycle.abilities.apply_game_mode(gamemode);
        {
            let mut players = self.server.players.write().unwrap();
            players.player_motion_runtime.register_native(&player, &lifecycle, &Default::default(),
                Vec3::ZERO, [0.1, 0.2, 0.3]).unwrap();
            players.player_food_runtime.register_native(&player, &lifecycle).unwrap();
            players.item_use_runtime.register_native(&player).unwrap();
            players.player_effects.insert(id, Default::default());
            players.registry.register(player).unwrap();
            players.register_runtime_player(id, position, id as u64, LegacyRandomSource::new(90), uuid).unwrap();
            players.gameplay.install_player_stats(uuid, PlayerStats::default()).unwrap();
            players.player_lifecycle.insert(uuid, lifecycle);
            players.recipe_books.insert(uuid, Default::default());
            players.containers.insert(id, SharedContainer::new().0);
            let observer = players.observer_for(id, position, 2, 2).unwrap();
            players.observers.insert(id, observer);
        }
        for _ in 0..200 { self.server.poll_chunk_runtime().await.unwrap(); }
        self.server.players.write().unwrap().native_body_ready.insert(id);
        let chunk = ((at.0.floor() as i32).div_euclid(16), (at.2.floor() as i32).div_euclid(16));
        self.server.queue_chunk_view(id, chunk, 2, true).unwrap();
        for _ in 0..10 { self.server.send_chunk_phase().await.unwrap(); }
    }
    fn give(&self, id: i32, stack: ItemStack) {
        self.server.players.read().unwrap().containers[&id]
            .transact(|menu| { menu.set_hand_stack(0, stack)?; Ok(((), vec![])) }).unwrap();
    }
    async fn block(&self, at: (i32, i32, i32)) -> u32 {
        self.server.world.write().await.block(at.0, at.1, at.2).unwrap()
    }
    /// A creative player places one block on the ground.
    async fn place(&self, id: i32, item: &str, x: i32, z: i32) -> (i32, i32, i32) {
        self.give(id, stack(item, 1));
        let hit = Vec3::new(f64::from(x) + 0.5, f64::from(GROUND) + 1., f64::from(z) + 0.5);
        let result = self.server.interact_world_block(id, 0, (x, GROUND, z), geometry::Direction::Up, hit).await.unwrap();
        assert_eq!(result, main_world_interactions::MainInteractionResult::Applied);
        for _ in 0..50 {
            self.server.poll_chunk_runtime().await.unwrap();
            self.server.drain_world_interaction_phase().await.unwrap();
        }
        self.give(id, ItemStack::empty());
        (x, GROUND + 1, z)
    }
    /// The IDs of all queued packets for the test player, an item that appears
    /// as `ADD_ENTITY` and one that disappears as `REMOVE_ENTITIES`.
    fn packets(&mut self) -> Vec<i32> {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(PlayerEvent::WorldAudience { recipients, packets }) if recipients.contains(&PLAYER) =>
                    out.extend(packets.iter().map(|packet| packet.id)),
                Ok(PlayerEvent::Item(event)) => match &*event {
                    RuntimeEntityEvent::Update { .. } => out.push(ADD_ENTITY),
                    RuntimeEntityEvent::Removed { .. } => out.push(REMOVE_ENTITIES),
                    _ => {}
                },
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return out,
            }
        }
    }
    fn orbs(&self) -> Vec<mc121_rust::experience::ExperienceOrbState> {
        self.server.players.read().unwrap().experience_runtime.snapshot().unwrap()
            .into_iter().map(|saved| saved.state).collect()
    }
    fn items(&self) -> Vec<ItemState> {
        self.server.players.read().unwrap().item_runtime.item_states().cloned().collect()
    }
}
fn stack(item: &str, count: i32) -> ItemStack {
    let id = (0..1333).find(|id| inventory::item_name(*id).is_some_and(|name| name == item)).unwrap();
    ItemStack::new(id, count).unwrap()
}
fn click(window_id: u8, state_id: i32, slot: i16, button: i8, kind: ClickType) -> ContainerClick {
    ContainerClick { window_id, state_id, slot, button, kind, changed_slots: BTreeMap::new(), carried: ItemStack::empty() }
}

#[tokio::test]
async fn throwing_furnace_output_awards_its_experience_before_the_item() {
    let mut test = TestServer::new("furnace-throw").await;
    test.join(PLAYER, 1, (8.5, 64., 8.5)).await;
    let at = test.place(PLAYER, "furnace", 10, 8).await;
    let server = test.server.clone();
    {
        let mut world = server.world.write().await;
        let mut players = server.players.write().unwrap();
        let before = match &*world {
            WorldBackend::Fixture(flat) => flat.native_block_entities().furnace_images(),
            _ => unreachable!(),
        };
        let WorldBackend::Fixture(flat) = &mut *world else { unreachable!() };
        let owners = flat.native_block_entities_mut();
        let mut state = mc121_rust::furnace::FurnaceState::new(FurnaceKind::Furnace);
        // Iron ingots of twelve smelted raw iron, 0.7 experience each.
        state.slots[2] = stack("iron_ingot", 10);
        state.record_recipe_used("minecraft:iron_ingot_from_smelting_raw_iron", 12).unwrap();
        owners.furnace_set_state(at, state).unwrap();
        players.entity_source.as_mut().unwrap().observe_owned_furnace_change(&world, &before).unwrap();
    }
    assert!(server.use_native_furnace(PLAYER, 0, at).await.unwrap());
    let window = server.players.read().unwrap().furnaces.window_id(PLAYER).unwrap();
    let ingot = stack("iron_ingot", 1).item_id;
    let uuid = server.players.read().unwrap().registry.get(PLAYER).unwrap().profile.uuid;
    let first_id = server.entities.load(Ordering::Relaxed);
    test.packets();

    // Q takes one ingot. 12 * 0.7 is 8.4: orbs of 7 and 1, or 7, 1 and 1.
    assert!(server.click_native_furnace(PLAYER, &click(window, 1, 2, 0, ClickType::Throw)).await.unwrap());
    let items = test.items();
    assert_eq!(items.len(), 1);
    assert_eq!((items[0].stack.item_id, items[0].stack.count, items[0].thrower), (ingot, 1, Some(uuid)));
    let orbs = test.orbs();
    let total: i32 = orbs.iter().map(|orb| orb.value * orb.count).sum();
    assert!((8..=9).contains(&total), "{total}");
    assert!(orbs.iter().all(|orb| orb.position_vec() == Vec3::new(8.5, 64., 8.5)));
    // The orbs have the lower IDs and are announced first.
    assert!(orbs.iter().all(|orb| orb.entity_id < items[0].entity_id));
    assert_eq!(orbs.iter().map(|orb| orb.entity_id).min(), Some(first_id));
    assert_eq!(server.entities.load(Ordering::Relaxed), items[0].entity_id + 1);
    // Orbs, the recipe unlock, the item and then the emptied slot.
    let mut packets = test.packets();
    packets.retain(|id| *id != 0x5a);
    packets.dedup();
    assert_eq!(packets, [ADD_ORB, 0x41, ADD_ENTITY, 0x15]);
    let output = |world: &WorldBackend| match world {
        WorldBackend::Fixture(flat) => {
            let state = &flat.native_block_entities().furnace_entry(at).unwrap().image.furnace_state;
            (state.slots[2].count, state.recipes_used.len())
        }
        _ => unreachable!(),
    };
    assert_eq!(output(&*server.world.read().await), (9, 0));

    // Ctrl+Q takes the rest, which has no experience left.
    assert!(server.click_native_furnace(PLAYER, &click(window, 1, 2, 1, ClickType::Throw)).await.unwrap());
    assert_eq!(test.items().iter().map(|item| item.stack.count).collect::<Vec<_>>(), [1, 9]);
    assert_eq!(test.orbs().len(), orbs.len());
    assert_eq!(output(&*server.world.read().await), (0, 0));
    let mut players = server.players.write().unwrap();
    let stats = players.gameplay.stats_mut(uuid).unwrap();
    assert_eq!(stats.get(StatKey::new(1, ingot).unwrap()), 10);
    assert_eq!(stats.get(StatKey::new(ITEM_DROPPED, ingot).unwrap()), 10);
}

#[tokio::test]
async fn drops_outside_the_build_height_fall_like_any_other() {
    for rain_level in [0., 1.] {
        let test = TestServer::new("height-drops").await;
        test.join(PLAYER, 1, (8.5, 64., 8.5)).await;
        test.join(8, 0, (8.5, 340., 8.5)).await;
        test.join(9, 0, (12.5, -100., 8.5)).await;
        let server = test.server.clone();
        *server.players.write().unwrap().world_context.weather_mut() =
            WeatherState { old_rain_level: rain_level, rain_level, ..WeatherState::default() };
        let (now, border) = server.dig_context().unwrap();

        // Q with a full hand.
        test.give(8, stack("stone", 3));
        let container = server.players.read().unwrap().containers[&8].clone();
        server.execute_menu_action(8, &container, |menu| menu.drop_selected(false), None).await.unwrap();
        let thrown = test.items();
        assert_eq!(thrown.iter().map(|item| item.stack.count).collect::<Vec<_>>(), [1]);
        assert!(thrown[0].position.y > 341.);

        for id in [8, 9] {
            let mut world = server.world.write().await;
            let mut players = server.players.write().unwrap();
            let uuid = players.registry.get(id).unwrap().profile.uuid;
            players.player_lifecycle.get_mut(&uuid).unwrap().experience.level = 2;
            players.containers[&id].transact(|menu| { menu.set_hand_stack(0, stack("dirt", id))?; Ok(((), vec![])) }).unwrap();
            let kill = main_player_damage::DamageSource::new("generic_kill").unwrap();
            players.hurt_registered_player(id, kill, f32::MAX, &server.entity_events);
            server.process_deaths_locked(&mut world, &mut players, now, border);
        }
        let mut counts = test.items().iter().map(|item| item.stack.count).collect::<Vec<_>>();
        counts.sort();
        assert_eq!(counts, [1, 8, 9]);
        assert_eq!(test.orbs().iter().map(|orb| orb.value * orb.count).sum::<i32>(), 28);
        for id in [8, 9] {
            let empty = server.players.read().unwrap().containers[&id]
                .read(|menu| menu.inventory.selected_stack(0).unwrap().is_empty()).unwrap();
            assert!(empty);
        }

        // A burning entity asks for rain, also far outside the light sections.
        {
            let mut world = server.world.write().await;
            let mut players = server.players.write().unwrap();
            let LivePlayers { chunk_runtime, rain_context, .. } = &mut *players;
            let (lighting, manager) = chunk_runtime.native_lighting_parts().unwrap();
            let mut rain = mc121_rust::native_rain::NativeFlatPlainsRainFrame::new(
                rain_context.as_mut().unwrap(), lighting, manager);
            assert!(!rain.is_raining_at(&mut world, (8, -100, 8)).unwrap());
            assert!(rain.is_raining_at(&mut world, (8, 70, 8)).unwrap());
        }

        for _ in 0..400 {
            server.clock.write().unwrap().advance();
            server.poll_chunk_runtime().await.unwrap();
            server.tick_item_world().await.unwrap();
        }
        // The upper drops lie on the ground, the lower ones left the world.
        let items = test.items();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item.on_ground() && item.position.y == 64.));
        let orbs = test.orbs();
        assert_eq!(orbs.iter().map(|orb| orb.value * orb.count).sum::<i32>(), 14);
        assert!(orbs.iter().all(|orb| (64. ..65.).contains(&orb.position.y)));
    }
}

async fn fill(server: &Server, at: (i32, i32, i32), stacks: &[ItemStack]) {
    let mut world = server.world.write().await;
    let mut players = server.players.write().unwrap();
    let WorldBackend::Fixture(flat) = &mut *world else { unreachable!() };
    let owners = flat.native_block_entities_mut();
    let before = owners.images();
    let mut slots = vec![ItemStack::empty(); 27];
    slots[..stacks.len()].clone_from_slice(stacks);
    owners.write_slots(&mc121_rust::native_block_entities::ContainerKey(vec![at]), &slots).unwrap();
    players.entity_source.as_mut().unwrap().observe_owned_container_change(&world, &before).unwrap();
}
async fn viewers(server: &Server, at: (i32, i32, i32)) -> usize {
    match &*server.world.read().await {
        WorldBackend::Fixture(flat) => {
            let removal = flat.native_block_entities().prepare_container_removal(at,
                flat.block(at.0, at.1, at.2), 0).unwrap().unwrap();
            removal.viewers().len()
        }
        _ => unreachable!(),
    }
}
fn counts(stacks: impl IntoIterator<Item = ItemStack>, name: &str) -> i32 {
    let id = stack(name, 1).item_id;
    stacks.into_iter().filter(|stack| stack.item_id == id).map(|stack| stack.count).sum()
}

#[tokio::test]
async fn breaking_half_of_an_open_double_chest_drops_its_contents_and_closes_the_menu() {
    let mut test = TestServer::new("open-chest").await;
    test.join(PLAYER, 1, (8.5, 64., 6.5)).await;
    test.join(8, 1, (9.5, 64., 6.5)).await;
    let broken = test.place(PLAYER, "chest", 9, 8).await;
    let kept = test.place(PLAYER, "chest", 10, 8).await;
    let server = test.server.clone();
    fill(&server, broken, &[stack("dirt", 20), stack("stone", 7)]).await;
    fill(&server, kept, &[stack("cobblestone", 5)]).await;
    assert!(server.use_native_container(PLAYER, 0, kept).await.unwrap());
    let window = server.players.read().unwrap().native_containers.window_id(PLAYER).unwrap();
    assert_eq!((viewers(&server, broken).await, viewers(&server, kept).await), (1, 1));
    let top = {
        let container = server.players.read().unwrap().containers[&PLAYER].clone();
        container.transact(|menu| { menu.set_hand_stack(0, ItemStack::empty())?; Ok(((), vec![])) }).unwrap();
        match &*server.world.read().await {
            WorldBackend::Fixture(flat) => {
                let owners = flat.native_block_entities();
                owners.read_slots(&owners.resolve(kept, |p| Ok(flat.block(p.0, p.1, p.2))).unwrap()).unwrap()
            }
            _ => unreachable!(),
        }
    };
    let slot = |name: &str| top.iter().position(|slot| slot.item_id == stack(name, 1).item_id).unwrap() as i16;
    // The viewer has the stone on the cursor when the chest breaks.
    assert!(server.click_native_container(PLAYER, &click(window, 1, slot("stone"), 0, ClickType::Pickup)).await.unwrap());
    test.packets();

    server.handle_block_break(8, broken, mc121_rust::blocks::breaking::session::DigAction::Start).await.unwrap();
    assert_eq!(test.block(broken).await, 0);
    let dropped = || test.items().into_iter().map(|item| item.stack).collect::<Vec<_>>();
    assert_eq!((counts(dropped(), "dirt"), counts(dropped(), "stone"), dropped().len()), (20, 0, 1));

    // A click that crosses the break finds nothing to take.
    assert!(server.click_native_container(PLAYER, &click(window, 1, slot("dirt"), 0, ClickType::QuickMove)).await.unwrap());
    assert!(server.players.read().unwrap().native_containers.has_open(PLAYER));
    test.packets();
    server.tick_native_containers().await.unwrap();
    assert!(!server.players.read().unwrap().native_containers.has_open(PLAYER));
    // The emptied slot, the close, and the lid and sound of the other half.
    let packets = test.packets();
    let position = |id| packets.iter().position(|packet| *packet == id);
    assert!(position(0x15).unwrap() < position(0x12).unwrap());
    assert!(position(0x12).unwrap() < position(0x68).unwrap());
    assert_eq!(packets.iter().filter(|packet| **packet == 0x08).count(), 1);
    assert_eq!(viewers(&server, kept).await, 0);

    let inventory = server.players.read().unwrap().containers[&PLAYER]
        .read(|menu| (0..46).filter_map(|slot| menu.inventory.slot(slot).cloned()).collect::<Vec<_>>()).unwrap();
    let dropped = test.items().into_iter().map(|item| item.stack).collect::<Vec<_>>();
    assert_eq!((counts(inventory.clone(), "stone"), counts(inventory, "dirt")), (7, 0));
    assert_eq!((counts(dropped.clone(), "dirt"), dropped.len()), (20, 1));
    match &*server.world.read().await {
        WorldBackend::Fixture(flat) =>
            assert_eq!(counts(flat.native_block_entities().entry(kept).unwrap().image.slots.clone(), "cobblestone"), 5),
        _ => unreachable!(),
    };
}

#[tokio::test]
async fn a_new_barrel_does_not_continue_the_menu_of_the_broken_one() {
    let test = TestServer::new("open-barrel").await;
    test.join(PLAYER, 1, (8.5, 64., 6.5)).await;
    test.join(8, 1, (9.5, 64., 6.5)).await;
    let at = test.place(8, "barrel", 9, 8).await;
    let server = test.server.clone();
    fill(&server, at, &[stack("dirt", 3)]).await;
    assert!(server.use_native_container(PLAYER, 0, at).await.unwrap());
    let open = |state| inventory::block_state_property(state, "open").unwrap();
    assert_eq!(open(test.block(at).await), "true");

    server.handle_block_break(8, at, mc121_rust::blocks::breaking::session::DigAction::Start).await.unwrap();
    assert_eq!(test.block(at).await, 0);
    assert_eq!(test.place(8, "barrel", 9, 8).await, at);
    fill(&server, at, &[stack("stone", 4)]).await;
    assert!(server.players.read().unwrap().native_containers.has_open(PLAYER));
    for _ in 0..8 {
        server.clock.write().unwrap().advance();
        server.poll_chunk_runtime().await.unwrap();
        server.tick_block_world().await.unwrap();
        server.tick_native_containers().await.unwrap();
        assert!(!server.players.read().unwrap().native_containers.has_open(PLAYER));
        assert_eq!(open(test.block(at).await), "false");
    }
    assert_eq!(viewers(&server, at).await, 0);
    let dropped = test.items().into_iter().map(|item| item.stack).collect::<Vec<_>>();
    assert_eq!((counts(dropped.clone(), "dirt"), dropped.len()), (3, 1));
}

#[tokio::test]
async fn a_treasure_map_chest_opens_and_breaks() {
    let test = TestServer::new("map-chest").await;
    test.join(PLAYER, 1, (8.5, 64., 6.5)).await;
    let server = test.server.clone();
    let map = stack("map", 1).item_id;
    for (x, open) in [(7, true), (10, false)] {
        let at = test.place(PLAYER, "chest", x, 8).await;
        {
            let mut world = server.world.write().await;
            let mut players = server.players.write().unwrap();
            let WorldBackend::Fixture(flat) = &mut *world else { unreachable!() };
            let state = flat.block(at.0, at.1, at.2);
            let owners = flat.native_block_entities_mut();
            let before = owners.images();
            let table = Tag::Compound(vec![("LootTable".into(), Tag::String("minecraft:chests/shipwreck_map".into()))]);
            owners.load_nbt(at, state, table).unwrap();
            players.entity_source.as_mut().unwrap().observe_owned_container_change(&world, &before).unwrap();
        }
        if open {
            assert!(server.use_native_container(PLAYER, 0, at).await.unwrap());
            assert!(server.players.read().unwrap().native_containers.has_open(PLAYER));
        }
        server.handle_block_break(PLAYER, at, mc121_rust::blocks::breaking::session::DigAction::Start).await.unwrap();
        assert_eq!(test.block(at).await, 0);
        let maps = test.items().iter()
            .filter(|item| item.stack.item_id == map && item.stack.components.len() == 1)
            .map(|item| item.stack.count).sum::<i32>();
        assert_eq!(maps, if open { 1 } else { 2 });
    }
}
