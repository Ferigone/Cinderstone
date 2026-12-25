// SPDX-License-Identifier: GPL-2.0-only
use super::*;

/// A player with the health, food and packets that effects touch.
struct Host {
    effects: PlayerEffects,
    ticks: i32,
    health: f32,
    absorption: f32,
    exhaustion: f32,
    eaten: Vec<(i32, f32)>,
    random: LegacyRandomSource,
    visuals: Option<EffectVisuals>,
    log: Vec<String>,
    /// Clears the effects inside the next hit, as a totem does.
    totem: bool,
}

impl Host {
    fn new() -> Self {
        Self {
            effects: PlayerEffects::default(),
            ticks: 0,
            health: 20.,
            absorption: 0.,
            exhaustion: 0.,
            eaten: vec![],
            random: LegacyRandomSource::new(1),
            visuals: None,
            log: vec![],
            totem: false,
        }
    }
    fn add(&mut self, id: i32, duration: i32, amplifier: i32) -> bool {
        add_effect(self, Effect::new(id, duration, amplifier)).unwrap()
    }
    fn tick(&mut self, ticks: i32) {
        for _ in 0..ticks {
            self.ticks += 1;
            tick_effects(self).unwrap();
        }
    }
    fn value(&self, attribute: PlayerAttribute) -> f64 {
        self.effects.attributes.value(attribute)
    }
    fn state(&self, id: i32) -> Option<(i32, i32)> {
        self.effects.get(id).map(|effect| (effect.duration(), effect.amplifier()))
    }
    fn log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }
}

impl PlayerEffectHost for Host {
    fn effects(&mut self) -> Result<&mut PlayerEffects> { Ok(&mut self.effects) }
    fn entity_id(&self) -> i32 { 7 }
    fn tick_count(&mut self) -> Result<i32> { Ok(self.ticks) }
    fn is_spectator(&mut self) -> Result<bool> { Ok(false) }
    fn health(&mut self) -> Result<f32> { Ok(self.health) }
    fn set_health(&mut self, health: f32) -> Result<()> {
        self.health = health.clamp(0., self.value(PlayerAttribute::MaxHealth) as f32);
        Ok(())
    }
    fn absorption(&mut self) -> Result<f32> { Ok(self.absorption) }
    fn set_absorption(&mut self, amount: f32) -> Result<()> {
        self.absorption = amount.clamp(0., self.value(PlayerAttribute::MaxAbsorption) as f32);
        Ok(())
    }
    fn hurt(&mut self, source: EffectDamage, amount: f32) -> Result<()> {
        self.log.push(format!("hurt {source:?} {amount}"));
        if std::mem::take(&mut self.totem) {
            self.health = 1.;
            remove_all_effects(self)?;
            add_effect(self, Effect::new(REGENERATION, 900, 1))?;
            return Ok(());
        }
        self.health = (self.health - amount).max(0.);
        Ok(())
    }
    fn exhaust(&mut self, amount: f32) -> Result<()> { self.exhaustion += amount; Ok(()) }
    fn eat(&mut self, nutrition: i32, saturation: f32) -> Result<()> { self.eaten.push((nutrition, saturation)); Ok(()) }
    fn send(&mut self, packet: Packet) -> Result<()> {
        self.log.push(format!("{:x} {:?}", packet.id, &packet.payload[1..]));
        Ok(())
    }
    fn sound(&mut self, name: &'static str) -> Result<()> { self.log.push(name.into()); Ok(()) }
    fn random(&mut self) -> Result<&mut LegacyRandomSource> { Ok(&mut self.random) }
    fn publish(&mut self, visuals: EffectVisuals) -> Result<()> { self.visuals = Some(visuals); Ok(()) }
    fn unowned(&mut self, what: &'static str) { self.log.push(what.into()); }
}

#[test]
fn a_stronger_short_effect_hides_the_longer_one_until_it_ends() {
    let mut host = Host::new();
    assert!(host.add(SPEED, 100, 0));
    assert_eq!(host.log(), ["76 [0, 0, 100, 14]"]);
    assert!(host.add(SPEED, 10, 1));
    assert_eq!(host.log(), ["76 [0, 1, 10, 6]"]);
    let speed = |amplifier: f64| f64::from(0.1_f32) * (1. + f64::from(0.2_f32) * amplifier);
    assert_eq!(host.value(PlayerAttribute::MovementSpeed), speed(2.));
    // Weaker and shorter than the hidden one: refused.
    assert!(!host.add(SPEED, 5, 0));
    host.tick(9);
    assert_eq!(host.state(SPEED), Some((1, 1)));
    assert!(host.log().is_empty());
    host.tick(1);
    assert_eq!(host.state(SPEED), Some((90, 0)));
    assert_eq!(host.log(), ["76 [0, 0, 90, 6]"]);
    assert_eq!(host.value(PlayerAttribute::MovementSpeed), speed(1.));
    host.tick(90);
    assert_eq!(host.log(), ["43 [0]"]);
    assert_eq!(host.value(PlayerAttribute::MovementSpeed), f64::from(0.1_f32));
    assert!(!host.effects.has(SPEED));
}

#[test]
fn effects_are_sent_again_every_thirty_seconds_and_can_last_forever() {
    let mut host = Host::new();
    host.add(NIGHT_VISION, 1201, 0);
    host.add(LUCK, -1, 0);
    host.log();
    host.tick(1);
    assert_eq!(host.log(), ["76 [15, 0, 176, 9, 6]"]);
    host.tick(599);
    assert!(host.log().is_empty());
    host.tick(1);
    assert_eq!(host.log().len(), 1);
    assert_eq!(host.state(LUCK), Some((-1, 0)));
    assert!(remove_all_effects(&mut host).unwrap());
    assert!(!remove_all_effects(&mut host).unwrap());
    assert_eq!(host.log(), ["43 [15]", "43 [25]"]);
}

#[test]
fn periodic_effects_follow_their_amplifier() {
    // The interval is shifted right by the amplifier; Java masks it with 31.
    for (effect, amplifier, hits) in [
        (WITHER, 0, 10), (WITHER, 1, 20), (WITHER, 4, 200), (WITHER, 32, 10),
        (POISON, 0, 16), (POISON, 4, 400), (POISON, 5, 400),
    ] {
        let mut host = Host::new();
        host.health = 1000.;
        host.add(effect, 400, amplifier);
        host.tick(400);
        assert_eq!(1000. - host.health, hits as f32, "{effect} {amplifier}");
    }
    let mut host = Host::new();
    host.health = 1.;
    host.add(POISON, 200, 0);
    host.tick(200);
    assert_eq!(host.health, 1.);
    host.add(REGENERATION, 100, 0);
    host.tick(100);
    assert_eq!(host.health, 3.);
    host.add(HUNGER, 10, 1);
    host.tick(10);
    assert!((host.exhaustion - 0.1).abs() < 1e-6);
    host.add(SATURATION, 1, 2);
    host.tick(1);
    assert_eq!(host.eaten, [(3, 1.)]);
    assert!(!host.effects.has(SATURATION));
}

#[test]
fn health_boost_and_absorption_move_the_limits() {
    let mut host = Host::new();
    host.add(HEALTH_BOOST, 100, 1);
    heal(&mut host, 100.).unwrap();
    assert_eq!(host.health, 28.);
    remove_effect(&mut host, HEALTH_BOOST).unwrap();
    assert_eq!(host.health, 20.);
    host.add(ABSORPTION, 100, 3);
    assert_eq!(host.absorption, 16.);
    host.tick(1);
    host.absorption = 0.;
    host.log();
    host.tick(1);
    assert!(!host.effects.has(ABSORPTION));
    assert_eq!(host.log(), ["43 [21]"]);
    assert_eq!(host.value(PlayerAttribute::MaxAbsorption), 0.);
}

#[test]
fn a_totem_inside_a_tick_ends_the_loop() {
    let mut host = Host::new();
    host.add(WITHER, 40, 0);
    host.add(LUCK, 50, 0);
    host.totem = true;
    host.log();
    host.tick(1);
    assert_eq!(host.log(), ["hurt Wither 1", "43 [19]", "43 [25]", "76 [9, 1, 132, 7, 14]"]);
    assert_eq!(host.effects.iter().count(), 1);
    assert_eq!(host.state(REGENERATION), Some((900, 1)));
}

#[test]
fn entity_data_follows_visible_effects() {
    let mut host = Host::new();
    host.tick(1);
    assert_eq!(host.visuals.take().unwrap(), EffectVisuals { particles: vec![], ambient: None, invisible: false, glowing: false });
    host.tick(1);
    assert!(host.visuals.is_none());
    host.add(INVISIBILITY, 5, 0);
    add_effect(&mut host, Effect::with_flags(GLOWING, 5, 0, false, false, true)).unwrap();
    host.tick(1);
    let visuals = host.visuals.take().unwrap();
    assert_eq!((visuals.particles.len(), visuals.ambient, visuals.invisible, visuals.glowing), (1, Some(false), true, true));
    host.tick(4);
    let visuals = host.visuals.take().unwrap();
    assert_eq!((visuals.particles.len(), visuals.ambient, visuals.invisible, visuals.glowing), (0, None, false, false));
}

#[test]
fn potions_act_at_once_and_scale() {
    let mut host = Host::new();
    host.health = 5.;
    apply_instantaneous(&mut host, INSTANT_HEALTH, 1, 1.).unwrap();
    assert_eq!(host.health, 13.);
    apply_instantaneous(&mut host, INSTANT_DAMAGE, 0, 0.5).unwrap();
    assert_eq!((host.health, host.log()), (10., vec!["hurt OwnIndirectMagic 3".to_owned()]));
}

#[test]
fn saved_effects_keep_the_hidden_chain() {
    let mut host = Host::new();
    host.add(SPEED, 100, 0);
    host.add(SPEED, 10, 1);
    let (effects, attributes) = (host.effects.save(), host.effects.attributes.save());
    assert!(effects[0].hidden_effect.is_some());
    let loaded = PlayerEffects::load(&effects, &attributes).unwrap();
    assert_eq!((loaded.save(), loaded.attributes.save()), (effects.clone(), attributes));
    assert_eq!(loaded.attributes.value(PlayerAttribute::MovementSpeed), host.value(PlayerAttribute::MovementSpeed));
    let respawned = loaded.respawned();
    assert_eq!(respawned.iter().count(), 0);
    assert_eq!(respawned.attributes.value(PlayerAttribute::MovementSpeed), f64::from(0.1_f32));
    let mut broken = effects[0].clone();
    broken.id = "minecraft:nothing".into();
    assert!(broken.validate().is_err());
}

#[test]
fn a_very_deep_hidden_chain_still_saves() {
    let mut host = Host::new();
    for level in 0..200 {
        host.add(SPEED, 100_000 - level, level);
    }
    let saved = host.effects.save();
    let depth = std::iter::successors(Some(&saved[0]), |effect| effect.hidden_effect.as_deref()).count();
    assert_eq!((depth, saved[0].amplifier), (MAX_HIDDEN_DEPTH, 199));
    saved[0].validate().unwrap();
    let text = serde_json::to_vec(&vec![vec![&saved]]).unwrap();
    assert_eq!(serde_json::from_slice::<Vec<Vec<Vec<SavedEffect>>>>(&text).unwrap()[0][0], saved);
}

/// Traces, tables and attribute sums recorded from the original server by
/// `tools/effect_trace_generate.py`.
mod vectors {
    use super::*;
    use crate::{
        combat::attributes::{Definition, Key, Listener},
        effects::{
            attribute_instance::{AttributeInstance, Modifier},
            definitions::BUILTIN_ATTRIBUTE_SPECS,
            mob_effects::{effect_id, effect_particle, Category, MOB_EFFECTS, RESISTANCE, WATER_BREATHING},
            potions::POTIONS,
        },
        equipment::{EquipmentSlot, PlayerEquipment},
        inventory::{item_name, ItemStack},
        item_use::UseSpec,
        loot::enchant::{enchant, new_stack},
        survival::{Difficulty, FoodAction, FoodData, FoodTickContext},
    };
    use serde_json::Value;
    use std::{collections::VecDeque, sync::Arc};

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../fixtures/effect-trace-vectors.json")).unwrap()
    }
    fn list(value: &Value) -> &[Value] { value.as_array().unwrap() }
    fn int(value: &Value) -> i32 { value.as_i64().unwrap() as i32 }
    fn text(value: &Value) -> &str { value.as_str().unwrap() }
    fn single(value: &Value) -> f32 { f32::from_bits(int(value) as u32) }
    fn bits(value: &Value) -> u64 { text(value).parse::<i64>().unwrap() as u64 }
    fn double(value: &Value) -> f64 { f64::from_bits(bits(value)) }
    fn effect_flags(effect: &Effect) -> i32 {
        i32::from(effect.is_ambient()) | i32::from(effect.is_visible()) << 1 | i32::from(effect.show_icon()) << 2
    }
    fn item_id(key: &str) -> i32 {
        (0..2000).find(|id| item_name(*id) == key.strip_prefix("minecraft:")).unwrap()
    }
    fn stack(item: &Value) -> ItemStack {
        let Some(id) = item.get("id") else { return ItemStack::empty() };
        let mut stack = new_stack(text(id)).unwrap();
        if let Some(levels) = item.pointer("/components/minecraft:enchantments/levels") {
            for (id, level) in levels.as_object().unwrap() {
                enchant(&mut stack, id, int(level)).unwrap();
            }
        }
        stack
    }
    fn slot(name: &str) -> EquipmentSlot {
        match name {
            "mainhand" => EquipmentSlot::MainHand,
            "offhand" => EquipmentSlot::OffHand,
            "head" => EquipmentSlot::Head,
            "chest" => EquipmentSlot::Chest,
            "legs" => EquipmentSlot::Legs,
            "feet" => EquipmentSlot::Feet,
            _ => panic!("slot {name}"),
        }
    }

    /// Everything of the original player that a trace records. Whether a hit
    /// lands depends on the hurt cooldown, which is not under test here, so
    /// its recorded result is played back.
    struct Player {
        effects: PlayerEffects,
        ticks: i32,
        health: f32,
        absorption: f32,
        food: FoodData,
        natural_regeneration: bool,
        random: LegacyRandomSource,
        visuals: Option<EffectVisuals>,
        hits: VecDeque<Value>,
        log: Vec<Value>,
        equipment: PlayerEquipment,
        last_equipment: PlayerEquipment,
    }

    impl Player {
        fn hit(&mut self, kind: &str, amount: f32) -> Result<()> {
            let hit = self.hits.pop_front().expect("a hit that the original does not have");
            assert_eq!((text(&hit[1]), int(&hit[2])), (kind, amount.to_bits() as i32));
            if hit[3] == false {
                return Ok(());
            }
            let left = match self.effects.amplifier(RESISTANCE) {
                Some(amplifier) => (amount * (25 - (amplifier + 1) * 5) as f32 / 25.).max(0.),
                None => amount,
            };
            let absorbed = left.min(self.absorption);
            self.set_absorption(self.absorption - absorbed)?;
            if left > absorbed {
                self.set_health(self.health - (left - absorbed))?;
            }
            Ok(())
        }
        fn state(&self) -> Value {
            serde_json::json!([
                self.health.to_bits() as i32,
                self.absorption.to_bits() as i32,
                self.food.food_level,
                self.food.saturation.to_bits() as i32,
                self.food.exhaustion.to_bits() as i32
            ])
        }
        fn active(&self) -> Value {
            self.effects
                .iter()
                .map(|effect| {
                    let mut row = vec![
                        Value::from(*effect.effect()),
                        effect.amplifier().into(),
                        effect.duration().into(),
                        effect_flags(effect).into(),
                    ];
                    let mut chain = vec![];
                    let mut hidden = effect.hidden_effect();
                    while let Some(effect) = hidden {
                        chain.push(serde_json::json!([effect.amplifier(), effect.duration(), effect_flags(effect)]));
                        hidden = effect.hidden_effect();
                    }
                    if !chain.is_empty() {
                        row.push(chain.into());
                    }
                    Value::from(row)
                })
                .collect::<Vec<_>>()
                .into()
        }
        /// The parts of `ServerPlayer.tick` and `doTick` around the effects.
        fn tick(&mut self) -> Result<()> {
            self.ticks += 1;
            tick_effects(self)?;
            self.effects.attributes.change_equipment(&mut self.last_equipment, &self.equipment)?;
            refresh_dirty_attributes(self)?;
            let mut heals = vec![];
            let context = FoodTickContext {
                difficulty: Difficulty::Normal,
                natural_regeneration: self.natural_regeneration,
                health: self.health,
                max_health: self.effects.attributes.value(PlayerAttribute::MaxHealth) as f32,
            };
            self.food.tick_with(context, |action| heals.push(action));
            for action in heals {
                match action {
                    FoodAction::Heal(amount) => heal(self, amount)?,
                    FoodAction::Starve(_) => panic!("no trace starves"),
                }
            }
            let helmet = self.equipment.get(EquipmentSlot::Head);
            if !helmet.is_empty() && item_name(helmet.item_id) == Some("turtle_helmet") {
                add_effect(self, Effect::with_flags(WATER_BREATHING, 200, 0, false, false, true))?;
            }
            Ok(())
        }
    }

    impl PlayerEffectHost for Player {
        fn effects(&mut self) -> Result<&mut PlayerEffects> { Ok(&mut self.effects) }
        fn entity_id(&self) -> i32 { 7 }
        fn tick_count(&mut self) -> Result<i32> { Ok(self.ticks) }
        fn is_spectator(&mut self) -> Result<bool> { Ok(false) }
        fn health(&mut self) -> Result<f32> { Ok(self.health) }
        fn set_health(&mut self, health: f32) -> Result<()> {
            self.health = health.clamp(0., self.effects.attributes.value(PlayerAttribute::MaxHealth) as f32);
            Ok(())
        }
        fn absorption(&mut self) -> Result<f32> { Ok(self.absorption) }
        fn set_absorption(&mut self, amount: f32) -> Result<()> {
            self.absorption = amount.clamp(0., self.effects.attributes.value(PlayerAttribute::MaxAbsorption) as f32);
            Ok(())
        }
        fn hurt(&mut self, source: EffectDamage, amount: f32) -> Result<()> {
            let kind = match source {
                EffectDamage::Magic => "minecraft:magic",
                EffectDamage::OwnIndirectMagic => "minecraft:indirect_magic",
                EffectDamage::Wither => "minecraft:wither",
            };
            self.hit(kind, amount)
        }
        fn exhaust(&mut self, amount: f32) -> Result<()> { self.food.add_exhaustion(amount); Ok(()) }
        fn eat(&mut self, nutrition: i32, saturation: f32) -> Result<()> { self.food.eat(nutrition, saturation); Ok(()) }
        fn send(&mut self, packet: Packet) -> Result<()> {
            // The entity ID and every other small value take one byte.
            let mut reader = crate::protocol::Reader::new(&packet.payload[1..]);
            let effect = reader.varint()?;
            self.log.push(if packet.id == 0x43 {
                serde_json::json!(["send_remove", effect])
            } else {
                serde_json::json!(["send_effect", effect, reader.varint()?, reader.varint()?, reader.u8()?])
            });
            Ok(())
        }
        fn sound(&mut self, name: &'static str) -> Result<()> {
            self.log.push(serde_json::json!(["sound", format!("minecraft:{name}")]));
            Ok(())
        }
        fn random(&mut self) -> Result<&mut LegacyRandomSource> { Ok(&mut self.random) }
        fn publish(&mut self, visuals: EffectVisuals) -> Result<()> { self.visuals = Some(visuals); Ok(()) }
        fn unowned(&mut self, _: &'static str) {}
    }

    /// The recorded log entries that the effect code itself causes.
    fn expected_log(row: &Value) -> Vec<Value> {
        row.get("l").map(list).unwrap_or_default().iter()
            .filter(|entry| match text(&entry[0]) {
                "send_effect" | "send_remove" => true,
                "sound" => text(&entry[1]).contains("mob_effect"),
                _ => false,
            })
            .cloned()
            .collect()
    }

    #[test]
    fn traces_of_the_original_player_are_reproduced() {
        let fixture = fixture();
        let mut rows_checked = 0;
        for trace in list(&fixture["traces"]) {
            let name = text(&trace["name"]);
            // The totem belongs to the damage pipeline: see the test above.
            if name == "totem/wither" {
                continue;
            }
            let start = &trace["start"];
            let mut player = Player {
                effects: PlayerEffects::default(),
                ticks: 0,
                health: single(&start[0]),
                absorption: single(&start[1]),
                food: FoodData {
                    food_level: int(&start[2]),
                    saturation: single(&start[3]),
                    exhaustion: single(&start[4]),
                    ..Default::default()
                },
                natural_regeneration: trace.get("natural_regeneration").is_some_and(|on| *on == true),
                random: LegacyRandomSource::new(1),
                visuals: None,
                hits: VecDeque::new(),
                log: vec![],
                equipment: Default::default(),
                last_equipment: Default::default(),
            };
            let mut values: BTreeMap<i32, u64> =
                PlayerAttribute::ALL.iter().map(|a| (a.id(), a.base_value().to_bits())).collect();
            let mut state = start.clone();
            let mut rows = list(&trace["rows"]).iter().enumerate();
            for step in list(&trace["steps"]) {
                let number = |key: &str| step.get(key).map(int);
                let id = step.get("effect").map(|key| effect_id(text(key)).unwrap()).unwrap_or(-1);
                let op = text(&step["op"]);
                for _ in 0..if op == "tick" { number("n").unwrap() } else { 1 } {
                    let (index, row) = rows.next().unwrap();
                    let at = format!("{name} row {index}");
                    player.hits =
                        row.get("l").map(list).unwrap_or_default().iter().filter(|l| l[0] == "hurt").cloned().collect();
                    let flag = |key: &str, default| step.get(key).map_or(default, |on| *on == true);
                    let amplifier = number("amplifier").unwrap_or(0);
                    let mut result = None;
                    match op {
                        "tick" => player.tick().unwrap(),
                        "add" => {
                            let visible = flag("visible", true);
                            let effect = Effect::with_flags(id, number("duration").unwrap(), amplifier,
                                flag("ambient", false), visible, flag("icon", visible));
                            result = Some(add_effect(&mut player, effect).unwrap());
                        }
                        "instant" => {
                            let scale = step["scale"].as_f64().unwrap();
                            if flag("by_self", false) || id != INSTANT_DAMAGE {
                                apply_instantaneous(&mut player, id, amplifier, scale).unwrap();
                            } else {
                                // Without a source the damage is plain magic.
                                let recorded = player.hits[0].clone();
                                let amount = (scale * f64::from(6_i32.wrapping_shl(amplifier as u32)) + 0.5) as i32 as f32;
                                player.hit(text(&recorded[1]), amount).unwrap();
                            }
                        }
                        "remove" => result = Some(remove_effect(&mut player, id).unwrap()),
                        "clear" => result = Some(remove_all_effects(&mut player).unwrap()),
                        "set" => {
                            let value = |key: &str| step.get(key).map(|value| value.as_f64().unwrap() as f32);
                            if let Some(health) = value("health") { player.set_health(health).unwrap(); }
                            if let Some(amount) = value("absorption") { player.set_absorption(amount).unwrap(); }
                        }
                        // The damage pipeline, with its cooldown, is not under
                        // test here: only its outcome matters to the effects.
                        "hurt" => {
                            player.hits.clear();
                            if let Some(after) = row.get("s") {
                                player.health = single(&after[0]);
                                player.absorption = single(&after[1]);
                                player.food.exhaustion = single(&after[4]);
                            }
                        }
                        "equip" => player.equipment.set(slot(text(&step["slot"])), stack(step.get("item").unwrap_or(&Value::Null))),
                        _ => panic!("step {op}"),
                    }
                    assert!(player.hits.is_empty(), "{at}: a hit is missing");
                    if let (Some(result), Some(recorded)) = (result, row.get("r")) {
                        assert_eq!(result, *recorded == true, "{at}: result");
                    }
                    assert_eq!(player.active(), row["a"], "{at}: active effects");
                    if let Some(new) = row.get("s") { state = new.clone(); }
                    assert_eq!(player.state(), state, "{at}: health and food");
                    for entry in row.get("v").map(list).unwrap_or_default() {
                        values.insert(int(&entry[0]), bits(&entry[1]));
                    }
                    for (id, value) in &values {
                        let attribute = PlayerAttribute::from_id(*id).unwrap();
                        assert_eq!(player.effects.attributes.value(attribute).to_bits(), *value, "{at}: {attribute:?}");
                    }
                    assert_eq!(std::mem::take(&mut player.log), expected_log(row), "{at}: packets");
                    rows_checked += 1;
                }
            }
            assert!(rows.next().is_none());
        }
        assert!(rows_checked > 3000, "{rows_checked}");
    }

    #[test]
    fn tables_match_the_original_registries() {
        let fixture = fixture();
        for (def, row) in MOB_EFFECTS.iter().zip(list(&fixture["effects"])) {
            assert_eq!(format!("minecraft:{}", def.name), row["key"]);
            let category = match def.category {
                Category::Beneficial => "beneficial",
                Category::Harmful => "harmful",
                Category::Neutral => "neutral",
            };
            assert_eq!((category, def.color), (text(&row["category"]), int(&row["color"])), "{}", def.name);
            assert_eq!(def.instantaneous, row["instantaneous"] == true);
            assert_eq!((def.blend_ticks, def.particle), (int(&row["blend"]), int(&row["particle_id"])));
            let modifiers = list(&row["modifiers"]);
            assert_eq!(modifiers.len(), usize::from(def.modifier.is_some()), "{}", def.name);
            if let Some((attribute, amount, operation)) = def.modifier {
                assert_eq!((attribute.id(), amount.to_bits(), operation as i32),
                    (int(&modifiers[0][0]), bits(&modifiers[0][2]), int(&modifiers[0][3])), "{}", def.name);
                assert_eq!(format!("minecraft:effect.{}", def.name), modifiers[0][1]);
            }
            for (index, colour) in row["argb"].as_array().into_iter().flatten().enumerate() {
                let effect = Effect::with_flags(int(&row["id"]), 10, 0, index == 1, true, true);
                let particle = effect_particle(&effect).unwrap().unwrap();
                assert!(format!("{particle:?}").contains(&format!("{:?}", int(colour).to_be_bytes()).replace(['[', ']'], "")),
                    "{} {particle:?}", def.name);
            }
        }
        assert_eq!(POTIONS.len(), list(&fixture["potions"]).len());
        for (potion, row) in POTIONS.iter().zip(list(&fixture["potions"])) {
            let effects: Vec<_> = potion.instances()
                .map(|effect| serde_json::json!([effect.effect(), effect.duration(), effect.amplifier(), effect_flags(&effect)]))
                .collect();
            assert_eq!((potion.key, Value::from(effects)), (text(&row[1]), row[2].clone()));
        }
        for row in list(&fixture["foods"]) {
            let spec = UseSpec::for_stack(&ItemStack::new(item_id(text(&row["item"])), 1).unwrap()).unwrap();
            // The teleport of a chorus fruit has no owner yet.
            let Some(spec) = spec else {
                assert_eq!(row["item"], "minecraft:chorus_fruit");
                continue;
            };
            // The bottle has food properties that its own class never uses.
            if row["item"] == "minecraft:ominous_bottle" {
                continue;
            }
            assert_eq!((spec.nutrition, spec.saturation.to_bits()), (int(&row["nutrition"]), int(&row["saturation"]) as u32));
            // Drinking honey takes its own time.
            let duration = if row["item"] == "minecraft:honey_bottle" { 40 } else { int(&row["ticks"]) };
            assert_eq!((spec.duration, spec.always_eat), (duration, row["always"] == true), "{}", row["item"]);
            let effects: Vec<_> = spec.food_effects.iter()
                .map(|(effect, probability)| serde_json::json!([effect.effect(), effect.duration(), effect.amplifier(),
                    effect_flags(effect), probability.to_bits() as i32]))
                .collect();
            assert_eq!(Value::from(effects), row["effects"], "{}", row["item"]);
        }
    }

    #[test]
    fn equipment_gives_the_original_modifiers() {
        for row in list(&fixture()["equipment"]) {
            let slot = slot(text(&row[3]));
            let mut stack = new_stack(text(&row[0])).unwrap();
            if let Some(id) = row[1].as_str() {
                enchant(&mut stack, id, int(&row[2])).unwrap();
            }
            let actual: Vec<_> = crate::combat::attributes::stack_attribute_modifiers(&stack, slot).unwrap().iter()
                .map(|(attribute, modifier)| serde_json::json!([attribute, modifier.id().as_str(),
                    (modifier.amount().to_bits() as i64).to_string(), modifier.operation() as i32]))
                .collect();
            assert_eq!(Value::from(actual), row[4], "{} {}", row[0], row[1]);
        }
    }

    #[test]
    fn attribute_sums_match_bit_for_bit() {
        for row in list(&fixture()["attribute_maths"]) {
            let spec = BUILTIN_ATTRIBUTE_SPECS.iter().find(|spec| spec.name == text(&row["attribute"])).unwrap();
            let mut instance = AttributeInstance::<Definition, Key>::new(Arc::new(Definition(spec)));
            for (step, out) in list(&row["steps"]).iter().zip(list(&row["out"])) {
                let modifier = || Arc::new(Modifier::new(Key::new(text(&step[1])), double(&step[2]),
                    crate::player_attributes::operation(int(&step[3])).unwrap()));
                let done = match text(&step[0]) {
                    "base" => instance.set_base_value(double(&step[1]), &mut Listener).is_ok(),
                    "transient" => instance.add_transient_modifier(modifier(), &mut Listener).is_ok(),
                    "permanent" => instance.add_permanent_modifier(modifier(), &mut Listener).is_ok(),
                    "replace" => instance.add_or_replace_permanent_modifier(modifier(), &mut Listener).is_ok(),
                    "remove" => instance.remove_modifier_by_id(&Key::new(text(&step[1])), &mut Listener).unwrap(),
                    step => panic!("{step}"),
                };
                assert_eq!((done, instance.value().to_bits()), (out[0] == true, bits(&out[1])), "{} {step}", row["attribute"]);
            }
        }
    }
}
