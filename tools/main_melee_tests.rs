//! Melee hits between players of a whole native server: thorns, the smash of a
//! mace and the vectors of the original `Player.attack`.
use super::*;
use crate::main_player_attack::Interaction;
use mc121_rust::{
    combat::attributes::PlayerAttribute,
    entity_state::EntityPhysicalState,
    loot::enchant::{enchant, new_stack},
    player_movement::MovePacket,
};
use serde_json::{json, Value};

const VICTIM: i32 = 8;
const BYSTANDER: i32 = 9;
const CREATIVE: i32 = 10;
/// The menu slots of `EquipmentSlot.values()`.
const SLOTS: [(&str, usize); 6] = [("mainhand", 36), ("offhand", 45), ("feet", 8), ("legs", 7), ("chest", 6), ("head", 5)];

fn enchanted(item: &str, enchantments: &[(&str, i32)]) -> ItemStack {
    let mut stack = new_stack(&format!("minecraft:{item}")).unwrap();
    for (name, level) in enchantments { enchant(&mut stack, &format!("minecraft:{name}"), *level).unwrap(); }
    stack
}

impl TestServer {
    async fn fighters(name: &str) -> Self {
        let test = TestServer::new(name).await;
        for (id, gamemode, z) in [(PLAYER, 0, 0.5), (VICTIM, 0, 2.5), (BYSTANDER, 0, 12.5), (CREATIVE, 1, 14.5)] {
            test.join(id, gamemode, (8.5, 64., z)).await;
            test.edit(|players| players.player_combat.players.insert(id, Default::default()));
        }
        test
    }
    fn edit<T>(&self, change: impl FnOnce(&mut LivePlayers) -> T) -> T {
        change(&mut self.server.players.write().unwrap())
    }
    fn body<T>(&self, id: i32, change: impl FnOnce(&mut EntityPhysicalState) -> T) -> T {
        self.edit(|players| change(&mut players.player_motion_runtime.players.get_mut(&id).unwrap().motion.physical))
    }
    fn wear(&self, id: i32, slot: &str, stack: ItemStack) {
        let menu_slot = SLOTS.iter().find(|(name, _)| *name == slot).unwrap().1;
        self.edit(|players| {
            players.containers[&id].transact(|menu| { menu.set_inventory_slot(menu_slot, stack)?; Ok(((), vec![])) }).unwrap();
            players.update_equipment_attributes(id);
        });
    }
    /// The wear of a slot, or -1 when it is empty.
    fn damage(&self, id: i32, slot: &str) -> i32 {
        let menu_slot = SLOTS.iter().find(|(name, _)| *name == slot).unwrap().1;
        let stack = self.server.players.read().unwrap().containers[&id]
            .read(|menu| menu.inventory.slot(menu_slot).cloned()).unwrap().unwrap();
        if stack.is_empty() { -1 } else { stack.damage_value().unwrap() }
    }
    fn place_at(&self, id: i32, at: Vec3, on_ground: bool) {
        self.body(id, |body| { body.set_position(at); body.set_on_ground(on_ground); });
        let position = Position { x: at.x, y: at.y, z: at.z, yaw: 0., pitch: 0., on_ground };
        self.edit(|players| players.registry.update_position(id, position).unwrap());
    }
    fn health(&self, id: i32) -> f32 { self.server.players.read().unwrap().player_health(id).unwrap() }
    async fn hit(&self) {
        self.edit(|players| players.player_motion_runtime.players.get_mut(&PLAYER).unwrap().body.attack_strength_ticker = 100);
        let outcome = self.server.interact_entity(PLAYER, Interaction { target: VICTIM, attack: true, secondary: false }).await.unwrap();
        assert!(!outcome.invalid);
    }
    /// Every queued packet with its recipients.
    fn sent(&mut self) -> Vec<(Vec<i32>, Packet)> {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(PlayerEvent::WorldAudience { recipients, packets }) =>
                    out.extend(packets.iter().map(|packet| (recipients.to_vec(), packet.clone()))),
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return out,
            }
        }
    }
}
/// The raw IDs of the sounds.
fn sounds(sent: &[(Vec<i32>, Packet)]) -> Vec<i32> {
    sent.iter().filter(|(_, packet)| packet.id == 0x68)
        .map(|(_, packet)| Reader::new(&packet.payload).varint().unwrap() - 1).collect()
}
fn sound(name: &str) -> i32 { main_player_damage::sound(name).unwrap() }
fn entity_events(sent: &[(Vec<i32>, Packet)], id: i32) -> Vec<u8> {
    sent.iter().filter(|(_, packet)| packet.id == 0x1f && packet.payload[..4] == id.to_be_bytes())
        .map(|(_, packet)| packet.payload[4]).collect()
}

fn wire(value: &Value) -> ItemStack {
    let levels = value[1].as_object().unwrap().iter()
        .map(|(name, level)| (name.as_str(), level.as_i64().unwrap() as i32)).collect::<Vec<_>>();
    enchanted(value[0].as_str().unwrap(), &levels)
}
fn bits(value: f64) -> String { (value.to_bits() as i64).to_string() }

#[tokio::test]
async fn hits_end_like_those_of_the_original() {
    let vectors: Value = serde_json::from_str(include_str!("../fixtures/melee-enchantment-vectors.json")).unwrap();
    let mut test = TestServer::fighters("melee-vectors").await;
    for id in [PLAYER, VICTIM, BYSTANDER, CREATIVE] {
        test.edit(|players| players.player_effects.get_mut(&id).unwrap().attributes.set_base(PlayerAttribute::MaxHealth, 1000.));
    }
    // The vectors stand at x = 0.5, this world has its chunks around 8.5.
    let shift = 8.;
    for row in vectors["attack"].as_array().unwrap() {
        let input = &row["in"];
        let seed = input["seed"].as_i64().unwrap();
        let bystander = if input["bystander"]["creative"].as_bool() == Some(true) { CREATIVE } else { BYSTANDER };
        test.place_at(BYSTANDER + CREATIVE - bystander, Vec3::new(8.5, 100., 8.5), true);
        let actors = [(PLAYER, "attacker"), (VICTIM, "victim"), (bystander, "bystander")];
        for (index, (id, name)) in actors.into_iter().enumerate() {
            let spec = &input[name];
            for (slot, _) in SLOTS {
                test.wear(id, slot, spec["equipment"].get(slot).map_or(ItemStack::empty(), wire));
            }
            let at = [0, 1, 2].map(|axis| spec["at"][axis].as_f64().unwrap());
            test.place_at(id, Vec3::new(at[0] + shift, at[1], at[2]), spec["ground"].as_bool().unwrap_or(true));
            test.body(id, |body| {
                body.velocity = Vec3::ZERO;
                body.fall_distance = spec["fall"].as_f64().unwrap_or(0.) as f32;
                body.remaining_fire_ticks = -20;
            });
            test.edit(|players| {
                let uuid = players.registry.get(id).unwrap().profile.uuid;
                players.player_lifecycle.get_mut(&uuid).unwrap().food.exhaustion = 0.;
                players.set_player_health(id, 1000.).unwrap();
                players.player_combat.players.insert(id, Default::default());
                players.player_random.insert(id, LegacyRandomSource::new(seed + 1 + index as i64));
                let motion = &mut players.player_motion_runtime.players.get_mut(&id).unwrap().motion;
                motion.impulse = Default::default();
                motion.spawn_extra_particles_on_fall = false;
                if let Some(y) = input["impulse"].as_f64().filter(|_| id == PLAYER) {
                    motion.impulse.impact_position = Some(Vec3::new(0., y, 0.));
                    motion.set_ignore_fall_damage_from_impulse(true);
                }
            });
        }
        test.edit(|players| {
            *players.item_runtime.world_random_mut() = LegacyRandomSource::new(seed);
            players.player_motion_runtime.players.get_mut(&PLAYER).unwrap().body.attack_strength_ticker = input["ticker"].as_i64().unwrap() as i32;
        });
        test.sent();

        test.server.interact_entity(PLAYER, Interaction { target: VICTIM, attack: true, secondary: false }).await.unwrap();

        let states = actors.map(|(id, _)| {
            let damage = SLOTS.map(|(slot, _)| test.damage(id, slot));
            let health = test.health(id);
            test.edit(|players| {
                let next = players.player_random.get_mut(&id).unwrap().next_i64().to_string();
                let motion = &players.player_motion_runtime.players[&id].motion;
                let (body, impulse) = (&motion.physical, &motion.impulse);
                json!({
                    "health": health.to_bits() as i32,
                    "velocity": [bits(body.velocity.x), bits(body.velocity.y), bits(body.velocity.z)],
                    "fire": body.remaining_fire_ticks,
                    "fall": body.fall_distance.to_bits() as i32,
                    "exhaustion": players.player_lifecycle[&body.uuid].food.exhaustion.to_bits() as i32,
                    "damage": damage,
                    "impulse": [impulse.impact_position.map(|at| bits(at.y)), impulse.ignore_fall_damage,
                        impulse.reset_grace_time, motion.spawn_extra_particles_on_fall],
                    "next": next,
                })
            })
        });
        for ((id, name), (state, expected)) in actors.iter().zip(states.iter().zip(row["out"]["players"].as_array().unwrap())) {
            assert_eq!(state, expected, "{name} {id} of {input}");
        }
        let expected = row["out"]["sounds"].as_array().unwrap().iter().map(|name| {
            let name = name.as_str().unwrap();
            // Main looks items up without the namespace.
            sound(name.strip_prefix("minecraft:").filter(|name| name.starts_with("item.")).unwrap_or(name))
        }).collect::<Vec<_>>();
        assert_eq!(sounds(&test.sent()), expected, "{input}");
        let next = test.edit(|players| players.item_runtime.world_random_mut().next_i64().to_string());
        assert_eq!(json!(next), row["out"]["next"], "{input}");
    }
}

#[tokio::test]
async fn thorns_hurt_the_attacker_and_wear_out_the_armor() {
    let mut test = TestServer::fighters("thorns").await;
    let chest = |damage: i32| {
        // Level 7 always answers.
        let mut stack = enchanted("leather_chestplate", &[("thorns", 7)]);
        mc121_rust::blocks::breaking::harvest::hurt_and_break(&mut stack, damage, false, &mut LegacyRandomSource::new(0)).unwrap();
        stack
    };
    test.wear(VICTIM, "chest", chest(10));
    test.sent();
    test.hit().await;
    assert!((15. ..=19.).contains(&test.health(PLAYER)));
    // One from the hit and two from the answer.
    assert_eq!(test.damage(VICTIM, "chest"), 13);
    let sent = test.sent();
    assert!(sounds(&sent).contains(&sound("minecraft:enchant.thorns.hit")));
    assert!(entity_events(&sent, VICTIM).is_empty());

    // The last use breaks the chestplate, once and with its own event.
    for id in [PLAYER, VICTIM] { test.edit(|players| players.player_combat.players.insert(id, Default::default())); }
    test.wear(VICTIM, "chest", chest(77));
    test.hit().await;
    assert_eq!(test.damage(VICTIM, "chest"), -1);
    assert_eq!(entity_events(&test.sent(), VICTIM), [50]);
    assert!(test.items().is_empty());
}

#[tokio::test]
async fn an_attacker_killed_by_thorns_drops_the_worn_weapon_once() {
    let test = TestServer::fighters("thorns-death").await;
    test.wear(VICTIM, "chest", enchanted("iron_chestplate", &[("thorns", 7)]));
    test.wear(PLAYER, "mainhand", enchanted("iron_axe", &[]));
    test.edit(|players| players.set_player_health(PLAYER, 0.5).unwrap());
    test.hit().await;
    assert_eq!(test.health(PLAYER), 0.);
    assert!(test.health(VICTIM) > 0.);
    let items = test.items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].stack.item_id, stack("iron_axe", 1).item_id);
    assert_eq!(items[0].stack.damage_value().unwrap(), 2);
    assert_eq!(test.damage(PLAYER, "mainhand"), -1);
}

#[tokio::test]
async fn a_dead_victim_answers_only_when_it_keeps_its_armor() {
    for keep in [false, true] {
        let test = TestServer::fighters("thorns-victim").await;
        test.edit(|players| {
            players.world_context.rules.set("keepInventory", mc121_rust::world_rules::RuleValue::Boolean(keep)).unwrap();
            players.set_player_health(VICTIM, 0.5).unwrap();
        });
        test.wear(VICTIM, "chest", enchanted("iron_chestplate", &[("thorns", 7)]));
        test.hit().await;
        assert_eq!(test.health(VICTIM), 0.);
        assert_eq!(test.health(PLAYER) < 20., keep);
        assert_eq!(test.items().len(), usize::from(!keep));
    }
}

#[tokio::test]
async fn a_mace_smash_pushes_the_players_around_and_lands_softly() {
    let mut test = TestServer::fighters("smash").await;
    test.wear(PLAYER, "mainhand", enchanted("mace", &[("density", 1)]));
    test.place_at(PLAYER, Vec3::new(8.5, 65.5, 0.5), false);
    test.place_at(BYSTANDER, Vec3::new(10.5, 64., 2.5), true);
    test.body(PLAYER, |body| { body.fall_distance = 6.; body.velocity = Vec3::new(0.1, -1., 0.); });
    test.edit(|players| players.player_effects.get_mut(&VICTIM).unwrap().attributes.set_base(PlayerAttribute::MaxHealth, 100.));
    test.edit(|players| players.set_player_health(VICTIM, 100.).unwrap());
    test.sent();
    test.hit().await;
    // (6 of the mace, 18 of the fall and 3 of density) * 1.5
    assert_eq!(test.health(VICTIM), 100. - 40.5);
    assert_eq!(test.damage(PLAYER, "mainhand"), 1);
    test.body(PLAYER, |body| {
        assert_eq!(body.velocity, Vec3::new(0.1, f64::from(0.01_f32), 0.));
        assert_eq!(body.fall_distance, 0.);
    });
    assert!(test.body(BYSTANDER, |body| body.velocity.x > 1. && body.velocity.y > 0.6));
    let sent = test.sent();
    assert!(sounds(&sent).contains(&sound("item.mace.smash_ground_heavy")));
    let event = sent.iter().find(|(_, packet)| packet.id == 0x28).expect("smash particles");
    assert_eq!(event.1.payload[..4], 2013_i32.to_be_bytes());
    for id in [PLAYER, BYSTANDER] {
        assert!(sent.iter().any(|(recipients, packet)| packet.id == 0x5a && *recipients == [id]), "velocity of {id}");
    }

    // A long fall that ends above the start of the smash does not hurt.
    test.body(PLAYER, |body| body.fall_distance = 30.);
    for y in [65.2, 64.] {
        test.server.handle_player_motion(PLAYER, MovePacket {
            position: Some(Vec3::new(8.5, y, 0.5)), rotation: None, on_ground: y == 64.,
        }, 2).await.unwrap();
    }
    assert_eq!(test.health(PLAYER), 20.);
}
