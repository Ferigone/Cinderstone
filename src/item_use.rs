//! LivingEntity item-use clock and what eating or drinking an item does.
//! The host owns inventory, synchronized flags, RNG, sounds and criteria. This
//! module never substitutes an unsupported item subclass callback with a no-op.
use crate::{
    effects::{mob_effects::{effect_def, BAD_OMEN}, potions::POTIONS},
    inventory::{self, ItemStack},
    player_effects::Effect,
    protocol::Reader,
    random::LegacyRandomSource,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::{
    io,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};

/// java.lang.Math.RandomNumberGeneratorHolder owns one process-wide Random.
/// Its constructor seed uniquifier is distinct from Minecraft RandomSupport.
#[derive(Clone)]
pub struct JdkMathRandom(Arc<Mutex<LegacyRandomSource>>);
static MATH_RANDOM: OnceLock<Arc<Mutex<LegacyRandomSource>>> = OnceLock::new();
static MATH_INITIALIZE: Mutex<()> = Mutex::new(());
static JDK_SEED_UNIQUIFIER: AtomicU64 = AtomicU64::new(8_682_522_807_148_012);
impl JdkMathRandom {
    pub fn fresh() -> io::Result<Self> {
        let _initialization = MATH_INITIALIZE
            .lock()
            .map_err(|_| io::Error::other("Math.random initialization poisoned"))?;
        if let Some(random) = MATH_RANDOM.get() {
            return Ok(Self(Arc::clone(random)));
        }
        let mut old = JDK_SEED_UNIQUIFIER.load(Ordering::SeqCst);
        let seed = loop {
            let next = old.wrapping_mul(1_181_783_497_276_652_981);
            match JDK_SEED_UNIQUIFIER.compare_exchange(
                old,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    break (next ^ crate::random_seed::system_monotonic_nanos()? as u64) as i64
                }
                Err(actual) => old = actual,
            }
        };
        let random = Arc::new(Mutex::new(LegacyRandomSource::new(seed)));
        MATH_RANDOM
            .set(Arc::clone(&random))
            .map_err(|_| io::Error::other("Math.random owner already initialized"))?;
        Ok(Self(random))
    }
    pub fn next_f64(&self) -> Result<f64> {
        Ok(self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Math.random owner poisoned"))?
            .next_f64())
    }
    /// Holds the real shared stream throughout a synchronous callback. A real
    /// mutation prefix is retained if a later callback fails.
    pub fn with_random<T>(
        &self,
        call: impl FnOnce(&mut LegacyRandomSource) -> Result<T>,
    ) -> Result<T> {
        let mut random = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Math.random owner poisoned"))?;
        call(&mut random)
    }
    pub fn state48(&self) -> Result<u64> {
        Ok(self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Math.random owner poisoned"))?
            .state48())
    }
}

#[derive(Deserialize)]
struct Facts {
    minecraft: String,
    jar_sha256: String,
    items: Vec<(String, String, String, String, i32, i32)>,
    sounds: std::collections::BTreeMap<String, i32>,
    game_event_radii: std::collections::BTreeMap<String, i32>,
}
fn facts() -> &'static Facts {
    static DATA: OnceLock<Facts> = OnceLock::new();
    DATA.get_or_init(|| {
        let data: Facts = serde_json::from_str(include_str!("../fixtures/item-use-facts.json"))
            .expect("original1.21 item use dispatch");
        assert_eq!(data.minecraft, "1.21");
        assert_eq!(
            data.jar_sha256,
            "8d47de9a76ab47186deba6c9beda6f9345c6f73618fa5a157c57608be0505a01"
        );
        assert_eq!(data.items.len(), 1333);
        data
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UseKind {
    Food,
    Milk,
    Honey,
    Potion,
    SuspiciousStew,
    OminousBottle,
}
#[derive(Clone, Debug)]
pub struct UseSpec {
    pub kind: UseKind,
    pub has_food: bool,
    pub duration: i32,
    pub nutrition: i32,
    pub saturation: f32,
    pub always_eat: bool,
    pub sound: i32,
    /// FoodProperties.usingConvertsTo.
    pub converts_to: Option<ItemStack>,
    /// FoodProperties.effects with their probabilities.
    pub food_effects: Vec<(Effect, f32)>,
    /// What the potion, the stew or the ominous bottle itself holds.
    pub contents: Vec<Effect>,
}
/// What finishUsingItem does to the stack of a player without infinite
/// materials. Player.eat ignores Inventory.add's answer, so a bowl which fits
/// nowhere vanishes; the honey and milk classes drop theirs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsedUp {
    pub consumed: i32,
    pub remainder: ItemStack,
    pub drops_overflow: bool,
}
impl UseKind {
    /// `UseAnim.EAT`; the others are drunk.
    pub fn is_eaten(self) -> bool {
        matches!(self, Self::Food | Self::SuspiciousStew)
    }
}
impl UseSpec {
    pub fn used_up(&self) -> Result<UsedUp> {
        Ok(match self.kind {
            UseKind::Food | UseKind::SuspiciousStew => UsedUp {
                consumed: i32::from(self.has_food),
                remainder: self.converts_to.clone().unwrap_or_default(),
                drops_overflow: false,
            },
            UseKind::Honey => UsedUp {
                consumed: i32::from(self.has_food),
                remainder: ItemStack::new(item_id("glass_bottle")?, 1)?,
                drops_overflow: true,
            },
            UseKind::Potion => UsedUp {
                consumed: 1,
                remainder: ItemStack::new(item_id("glass_bottle")?, 1)?,
                drops_overflow: false,
            },
            UseKind::OminousBottle => UsedUp {
                consumed: 1,
                remainder: ItemStack::empty(),
                drops_overflow: false,
            },
            UseKind::Milk => UsedUp {
                consumed: 1,
                remainder: ItemStack::new(item_id("bucket")?, 1)?,
                drops_overflow: true,
            },
        })
    }
    pub fn for_stack(stack: &ItemStack) -> Result<Option<Self>> {
        Self::resolve(stack, false)
    }
    pub fn for_active_stack(stack: &ItemStack) -> Result<Option<Self>> {
        Self::resolve(stack, true)
    }
    fn resolve(stack: &ItemStack, allow_removed_food: bool) -> Result<Option<Self>> {
        if stack.is_empty() {
            return Ok(None);
        }
        let (use_owner, finish_owner, tick_owner, release_owner, drink, eat) = facts()
            .items
            .get(stack.item_id as usize)
            .context("unknown item-use dispatch")?;
        let kind = match (use_owner.as_str(), finish_owner.as_str()) {
            ("cvd", "cvd") => UseKind::Milk,
            ("cuf", "cuf") => UseKind::Honey,
            ("cul", "cul") => UseKind::Food,
            ("cvl", "cvl") => UseKind::Potion,
            ("cul", "cwf") => UseKind::SuspiciousStew,
            ("cvh", "cvh") => UseKind::OminousBottle,
            _ => return Ok(None),
        };
        ensure!(
            tick_owner == "cul" && release_owner == "cul",
            "nonempty item use/release callback requires actual owner"
        );
        // These override finishUsingItem and never call Item's food path.
        let food = if matches!(kind, UseKind::Milk | UseKind::Potion | UseKind::OminousBottle) {
            None
        } else {
            stack.component_value(20)?
        };
        if kind.is_eaten() && food.is_none() && !allow_removed_food {
            return Ok(None);
        }
        let has_food = food.is_some();
        let converts_to = match stack.effective_component_bytes(20).filter(|_| has_food) {
            Some(bytes) => food_converts_to(bytes)?,
            None => None,
        };
        ensure!(
            kind.is_eaten() || converts_to.is_none(),
            "honey bottle with a food conversion requires its own remainder order"
        );
        let mut food_effects = Vec::new();
        let (nutrition, saturation, always_eat, seconds) = if let Some(food) = food {
            for entry in food["effects"].as_array().context("food effects missing")? {
                food_effects.push((effect_instance(&entry["effect"])?, float(&entry["probability"])?));
            }
            let nutrition = food["nutrition"]
                .as_i64()
                .context("food nutrition missing")? as i32;
            let saturation = float(&food["saturationModifier"])?;
            let seconds = float(&food["secondsToEat"])?;
            ensure!(
                seconds.is_finite() && seconds > 0. && saturation.is_finite(),
                "invalid food properties"
            );
            (
                nutrition,
                saturation,
                food["canAlwaysEat"]
                    .as_bool()
                    .context("food permission missing")?,
                seconds,
            )
        } else {
            (0, 0., false, 0.)
        };
        Ok(Some(Self {
            kind,
            has_food,
            duration: match kind {
                UseKind::Milk | UseKind::Potion | UseKind::OminousBottle => 32,
                UseKind::Honey => 40,
                UseKind::Food | UseKind::SuspiciousStew => (seconds * 20.) as i32,
            },
            nutrition,
            saturation,
            always_eat,
            sound: if kind.is_eaten() { *eat } else { *drink },
            converts_to,
            food_effects,
            contents: contents(kind, stack)?,
        }))
    }
    pub fn burp_sound() -> i32 {
        facts().sounds["uj"]
    }
    pub fn game_event_radius(name: &str) -> Result<i32> {
        if name == "minecraft:drink" {
            return Ok(16);
        }
        facts()
            .game_event_radii
            .get(name)
            .copied()
            .context("unknown original item-use game event")
    }
}

/// Component values hold floats as their raw bits.
fn float(bits: &Value) -> Result<f32> {
    Ok(f32::from_bits(bits.as_u64().context("food number missing")? as u32))
}

/// `new MobEffectInstance(effect)` of a food or potion component. The copy leaves
/// out the hidden effect.
fn effect_instance(value: &Value) -> Result<Effect> {
    let id = value["id"].as_i64().context("effect ID missing")? as i32;
    ensure!(effect_def(id).is_some(), "unknown effect {id}");
    let details = &value["details"];
    let number = |name: &str| details[name].as_i64().context("effect number missing");
    let flag = |name: &str| details[name].as_bool().context("effect flag missing");
    Ok(Effect::with_hidden(
        id,
        number("duration")? as i32,
        number("amplifier")? as i32,
        flag("ambient")?,
        flag("showParticles")?,
        flag("showIcon")?,
        None,
    ))
}

fn contents(kind: UseKind, stack: &ItemStack) -> Result<Vec<Effect>> {
    let mut effects = Vec::new();
    match kind {
        UseKind::Potion => {
            let Some(value) = stack.component_value(31)? else { return Ok(effects) };
            if let Some(id) = value["potionId"].as_i64() {
                effects.extend(POTIONS.get(id as usize).context("unknown potion")?.instances());
            }
            for effect in value["customEffects"].as_array().context("custom effects missing")? {
                effects.push(effect_instance(effect)?);
            }
        }
        UseKind::SuspiciousStew => {
            let Some(value) = stack.component_value(32)? else { return Ok(effects) };
            for entry in value["effects"].as_array().context("stew effects missing")? {
                let id = entry["effect"].as_i64().context("stew effect missing")? as i32;
                ensure!(effect_def(id).is_some(), "unknown effect {id}");
                let duration = entry["duration"].as_i64().context("stew duration missing")? as i32;
                effects.push(Effect::new(id, duration, 0));
            }
        }
        UseKind::OminousBottle => {
            let amplifier = stack.component_value(41)?.and_then(|value| value.as_i64()).unwrap_or(0);
            effects.push(Effect::with_flags(BAD_OMEN, 120_000, amplifier as i32, false, false, true));
        }
        UseKind::Food | UseKind::Milk | UseKind::Honey => {}
    }
    Ok(effects)
}

fn food_converts_to(bytes: &[u8]) -> Result<Option<ItemStack>> {
    let mut fields = Reader::new(bytes);
    fields.varint()?;
    fields.f32()?;
    fields.bool()?;
    fields.f32()?;
    Ok(if fields.bool()? {
        Some(ItemStack::decode(fields.remaining())?.0)
    } else {
        None
    })
}

#[derive(Clone, Debug)]
pub struct ActiveUse {
    pub hand: i32,
    pub item_id: i32,
    pub remaining: i32,
}
#[derive(Clone, Debug, Default)]
pub struct ItemUseClock {
    pub active: Option<ActiveUse>,
}
pub trait ItemUseHost {
    fn use_flags(&mut self, hand: i32, using: bool) -> Result<()>;
    fn game_event(&mut self, name: &'static str) -> Result<()>;
    fn using_criterion(&mut self, stack: &ItemStack) -> Result<()>;
    fn trigger_effects(&mut self, spec: &UseSpec, count: i32) -> Result<()>;
    fn complete_event(&mut self) -> Result<()>;
    fn finish(&mut self, stack: &ItemStack, spec: &UseSpec, hand: i32) -> Result<()>;
}
impl ItemUseClock {
    pub fn is_using(&self) -> bool {
        self.active.is_some()
    }
    pub fn start(
        &mut self,
        hand: i32,
        stack: &ItemStack,
        spec: &UseSpec,
        host: &mut impl ItemUseHost,
    ) -> Result<()> {
        ensure!((0..=1).contains(&hand), "invalid use hand");
        if stack.is_empty() || self.is_using() {
            return Ok(());
        }
        self.active = Some(ActiveUse {
            hand,
            item_id: stack.item_id,
            remaining: spec.duration,
        });
        host.use_flags(hand, true)?;
        host.game_event("minecraft:item_interact_start")
    }
    pub fn stop(&mut self, host: &mut impl ItemUseHost) -> Result<()> {
        if let Some(active) = self.active.take() {
            host.use_flags(active.hand, false)?;
            host.game_event("minecraft:item_interact_finish")?;
        }
        Ok(())
    }
    pub fn tick(
        &mut self,
        current: &ItemStack,
        spec: Option<&UseSpec>,
        host: &mut impl ItemUseHost,
    ) -> Result<()> {
        let Some(active) = &mut self.active else {
            return Ok(());
        };
        // ItemStack.isSameItem compares item identity, not count/components.
        // LivingEntity then rebinds useItem to this actual current hand stack.
        if current.is_empty() || current.item_id != active.item_id {
            return self.stop(host);
        }
        let spec = spec.context("active item changed to unsupported use callback")?;
        host.using_criterion(current)?;
        let elapsed = spec.duration.wrapping_sub(active.remaining);
        let threshold = (spec.duration as f32 * 0.21875_f32) as i32;
        if elapsed > threshold && active.remaining % 4 == 0 {
            host.trigger_effects(spec, 5)?;
        }
        active.remaining = active.remaining.wrapping_sub(1);
        if active.remaining == 0 {
            let hand = active.hand;
            host.complete_event()?;
            host.trigger_effects(spec, 16)?;
            host.finish(current, spec, hand)?;
            self.stop(host)?;
        }
        Ok(())
    }
}

pub fn item_id(name: &str) -> Result<i32> {
    static IDS: OnceLock<std::collections::BTreeMap<String, i32>> = OnceLock::new();
    IDS.get_or_init(|| {
        (0..1333)
            .filter_map(|id| inventory::item_name(id).map(|n| (n.to_owned(), id)))
            .collect()
    })
    .get(name.strip_prefix("minecraft:").unwrap_or(name))
    .copied()
    .with_context(|| format!("unknown item {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::PlayerContainer;

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::new(item_id(name).unwrap(), count).unwrap()
    }
    /// Finish one use of `held` with the given amount of free inventory slots.
    fn finish(held: ItemStack, full: bool) -> (PlayerContainer, ItemStack) {
        let mut menu = PlayerContainer::new();
        if full {
            for slot in 9..45 {
                menu.inventory.set_creative_slot(slot, item("stone", 64)).unwrap();
            }
        }
        menu.set_hand_stack(0, held.clone()).unwrap();
        let used = UseSpec::for_stack(&held).unwrap().unwrap().used_up().unwrap();
        let rest = menu.use_up_hand_item(0, used.consumed, used.remainder).unwrap();
        (menu, rest)
    }
    fn hand(menu: &PlayerContainer) -> &ItemStack {
        menu.inventory.selected_stack(0).unwrap()
    }

    #[test]
    fn a_consumed_effect_leaves_its_hidden_one_behind() {
        let details = |hidden| serde_json::json!({"amplifier":1,"duration":100,"ambient":false,"showParticles":true,"showIcon":true,"hiddenEffect":hidden});
        let effect = effect_instance(&serde_json::json!({"id":0,"details":details(details(Value::Null))})).unwrap();
        assert!(effect.hidden_effect().is_none());
        assert_eq!((effect.duration(), effect.amplifier()), (100, 1));
    }
    #[test]
    fn survival_food_shrinks_by_one_and_bowls_return_to_an_emptied_hand() {
        let (menu, rest) = finish(item("bread", 5), false);
        assert_eq!((hand(&menu), &rest), (&item("bread", 4), &ItemStack::empty()));
        assert!(hand(&finish(item("bread", 1), false).0).is_empty());
        for stew in ["mushroom_stew", "rabbit_stew", "beetroot_soup"] {
            let (menu, rest) = finish(item(stew, 1), true);
            assert_eq!((hand(&menu), &rest), (&item("bowl", 1), &ItemStack::empty()));
        }
    }
    #[test]
    fn survival_bottle_and_bucket_remainders_use_hand_then_inventory_then_overflow() {
        let (menu, _) = finish(item("honey_bottle", 1), true);
        assert_eq!(hand(&menu), &item("glass_bottle", 1));
        let (menu, rest) = finish(item("honey_bottle", 3), false);
        assert_eq!(hand(&menu), &item("honey_bottle", 2));
        assert!(rest.is_empty());
        assert_eq!(menu.inventory.slot(37), Some(&item("glass_bottle", 1)));
        let (menu, rest) = finish(item("honey_bottle", 3), true);
        assert_eq!((hand(&menu), rest), (&item("honey_bottle", 2), item("glass_bottle", 1)));
        assert_eq!(hand(&finish(item("milk_bucket", 1), true).0), &item("bucket", 1));
    }
    #[test]
    fn only_player_eat_discards_an_unplaceable_remainder() {
        let drops = |name| {
            UseSpec::for_stack(&item(name, 1)).unwrap().unwrap().used_up().unwrap().drops_overflow
        };
        assert!(!drops("mushroom_stew") && drops("honey_bottle") && drops("milk_bucket"));
        assert!(!drops("potion"));
    }
    #[test]
    fn survival_potions_return_bottles_that_may_be_lost() {
        assert_eq!(hand(&finish(item("potion", 1), true).0), &item("glass_bottle", 1));
        assert!(hand(&finish(item("ominous_bottle", 1), true).0).is_empty());
        assert_eq!(hand(&finish(item("ominous_bottle", 3), true).0), &item("ominous_bottle", 2));
        assert_eq!(hand(&finish(item("suspicious_stew", 1), true).0), &item("bowl", 1));
    }
    #[test]
    fn food_effects_follow_the_vanilla_table() {
        let effects = |name: &str| -> Vec<(i32, i32, i32, f32)> {
            let spec = UseSpec::for_stack(&item(name, 1)).unwrap().unwrap();
            spec.food_effects.iter().map(|(e, p)| (*e.effect(), e.duration(), e.amplifier(), *p)).collect()
        };
        use crate::effects::mob_effects::*;
        assert_eq!(effects("rotten_flesh"), [(HUNGER, 600, 0, 0.8)]);
        assert_eq!(effects("chicken"), [(HUNGER, 600, 0, 0.3)]);
        assert_eq!(effects("spider_eye"), [(POISON, 100, 0, 1.)]);
        assert_eq!(effects("poisonous_potato"), [(POISON, 100, 0, 0.6)]);
        assert_eq!(effects("golden_apple"), [(REGENERATION, 100, 1, 1.), (ABSORPTION, 2400, 0, 1.)]);
        assert_eq!(
            effects("enchanted_golden_apple"),
            [(REGENERATION, 400, 1, 1.), (RESISTANCE, 6000, 0, 1.), (FIRE_RESISTANCE, 6000, 0, 1.), (ABSORPTION, 2400, 3, 1.)]
        );
        assert_eq!(effects("pufferfish"), [(POISON, 1200, 1, 1.), (HUNGER, 300, 2, 1.), (NAUSEA, 300, 0, 1.)]);
        assert!(effects("bread").is_empty());
    }
    #[test]
    fn an_ominous_bottle_holds_a_hidden_bad_omen() {
        let spec = UseSpec::for_stack(&item("ominous_bottle", 1)).unwrap().unwrap();
        let [omen] = &spec.contents[..] else { panic!("one effect expected") };
        assert_eq!((*omen.effect(), omen.duration(), omen.amplifier()), (BAD_OMEN, 120_000, 0));
        assert!(!omen.is_visible() && omen.show_icon() && !omen.is_ambient());
        assert_eq!((spec.kind, spec.duration), (UseKind::OminousBottle, 32));
        assert!(UseSpec::for_stack(&item("potion", 1)).unwrap().unwrap().contents.is_empty());
    }
}
