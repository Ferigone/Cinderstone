// SPDX-License-Identifier: GPL-2.0-only
//! Death messages: `CombatTracker.getDeathMessage` and
//! `DamageSource.getLocalizedDeathMessage`.
//!
//! The owner of the combat entries resolves every name when the entity dies, as
//! Java does: display names and the held weapon are those of the moment of death.

use super::damage_source::DeathMessageType;
use super::damage_types::DamageTypeFacts;
use crate::components::text::{
    Arg, ClickAction, ClickEvent, Component, Contents, HoverEvent, Style, TextColor,
};
use crate::inventory::ItemStack;
use crate::loot::enchant::item_enchantments;
use crate::nbt::Tag;
use crate::protocol::Reader;
use anyhow::Result;

const CUSTOM_NAME: i32 = 5;
const RARITY: i32 = 8;

/// The causing entity of a damage source (`DamageSource.getEntity`). When a
/// source has only a direct entity, pass that one with `weapon: None`.
#[derive(Clone)]
pub struct Attacker {
    pub entity_id: i32,
    /// `Entity.getDisplayName`.
    pub name: Component,
    /// `ItemStack.getDisplayName` of the main hand, brackets included, only when
    /// the stack has a custom name; see [`weapon_display_name`].
    pub weapon: Option<Component>,
}

/// One `CombatEntry`, oldest first in the slice given to [`death_message`].
pub struct DeathEntry<'a> {
    pub damage_type: &'a DamageTypeFacts,
    pub damage: f32,
    pub fall_distance: f32,
    /// `FallLocation.id`: `generic`, `ladder`, `vines`, `water`, ...
    pub fall_location: Option<&'a str>,
    pub attacker: Option<Attacker>,
}

impl DeathEntry<'_> {
    /// `#always_most_significant_fall`: falling out of the world.
    fn is_always_significant(&self) -> bool {
        self.damage_type.is("minecraft:always_most_significant_fall")
    }

    fn is_fall(&self) -> bool {
        self.damage_type.is("minecraft:is_fall")
    }
}

/// `CombatTracker.getDeathMessage`. `victim` is the display name of the dead
/// entity, `kill_credit` that of `LivingEntity.getKillCredit`.
pub fn death_message(
    victim: &Component,
    entries: &[DeathEntry<'_>],
    kill_credit: Option<&Component>,
) -> Component {
    let Some(last) = entries.last() else {
        return translatable("death.attack.generic", [victim]);
    };
    match (last.damage_type.death_message_type, most_significant_fall(entries)) {
        (DeathMessageType::FallVariants, Some(fall)) => {
            fall_message(victim, fall, last.attacker.as_ref())
        }
        (DeathMessageType::IntentionalGameDesign, _) => {
            let key = format!("death.attack.{}", last.damage_type.message_id);
            let mut link = in_square_brackets(&translatable(format!("{key}.link"), []));
            link.style = intentional_game_design_style();
            translatable(format!("{key}.message"), [victim, &link])
        }
        _ => localized_death_message(victim, last, kill_credit),
    }
}

/// `ItemStack.getDisplayName` of a held stack, or `None` when it has no custom
/// name and a death message therefore does not mention it. The `show_item` hover
/// event of Java is missing because the text component model cannot express it.
pub fn weapon_display_name(stack: &ItemStack) -> Result<Option<Component>> {
    let Some(bytes) = stack.effective_component_bytes(CUSTOM_NAME) else {
        return Ok(None);
    };
    let mut name = Component::literal("");
    name.siblings.push(Component::from_nbt(&Tag::decode_anonymous(bytes)?)?);
    name.style.italic = Some(true);
    let rarity = match stack.effective_component_bytes(RARITY) {
        Some(bytes) => Reader::new(bytes).varint()?,
        None => 0,
    };
    // `ItemStack.getRarity`: an enchanted stack is at least rare.
    let color = match (rarity, !item_enchantments(stack, false)?.is_empty()) {
        (3, _) | (2, true) => "light_purple",
        (2, false) | (_, true) => "aqua",
        (1, false) => "yellow",
        _ => "white",
    };
    let mut display = in_square_brackets(&name);
    display.style.color = Some(TextColor::parse(color)?);
    Ok(Some(display))
}

/// `CombatTracker.getMostSignificantFall`.
fn most_significant_fall<'e, 'a>(entries: &'e [DeathEntry<'a>]) -> Option<&'e DeathEntry<'a>> {
    let mut fall = None;
    let mut best_distance = 0.0;
    let mut located = None;
    let mut best_damage = 0.0;
    for (index, entry) in entries.iter().enumerate() {
        let always = entry.is_always_significant();
        let distance = if always { f32::MAX } else { entry.fall_distance };
        if (always || entry.is_fall()) && distance > 0.0 && (fall.is_none() || distance > best_distance) {
            // The entry before the fall tells what made the victim fall.
            fall = Some(&entries[index.saturating_sub(1)]);
            best_distance = distance;
        }
        if entry.fall_location.is_some() && (located.is_none() || entry.damage > best_damage) {
            located = Some(entry);
            best_damage = entry.damage;
        }
    }
    fall.filter(|_| best_distance > 5.0)
        .or_else(|| located.filter(|_| best_damage > 5.0))
}

/// `CombatTracker.getFallMessage`; `last` is the attacker of the final entry.
fn fall_message(victim: &Component, fall: &DeathEntry<'_>, last: Option<&Attacker>) -> Component {
    if fall.is_fall() || fall.is_always_significant() {
        let location = fall.fall_location.unwrap_or("generic");
        return translatable(format!("death.fell.accident.{location}"), [victim]);
    }
    match (&fall.attacker, last) {
        // Java compares the display names, not the entities.
        (Some(cause), last) if last.is_none_or(|last| last.name != cause.name) => {
            attributed("death.fell.assist", victim, cause)
        }
        (_, Some(last)) => attributed("death.fell.finish", victim, last),
        _ => translatable("death.fell.killer", [victim]),
    }
}

/// `DamageSource.getLocalizedDeathMessage`.
fn localized_death_message(
    victim: &Component,
    entry: &DeathEntry<'_>,
    kill_credit: Option<&Component>,
) -> Component {
    let key = format!("death.attack.{}", entry.damage_type.message_id);
    match (&entry.attacker, kill_credit) {
        (Some(attacker), _) => attributed(&key, victim, attacker),
        (None, Some(credit)) => translatable(format!("{key}.player"), [victim, credit]),
        (None, None) => translatable(key, [victim]),
    }
}

/// `key` with (victim, attacker), or `key.item` with the named weapon added
/// (`CombatTracker.getMessageForAssistedFall` and the attack messages).
fn attributed(key: &str, victim: &Component, attacker: &Attacker) -> Component {
    match &attacker.weapon {
        Some(weapon) => translatable(format!("{key}.item"), [victim, &attacker.name, weapon]),
        None => translatable(key, [victim, &attacker.name]),
    }
}

fn translatable<const N: usize>(key: impl Into<String>, args: [&Component; N]) -> Component {
    Component {
        contents: Contents::Translatable {
            key: key.into(),
            fallback: None,
            args: args.into_iter().cloned().map(Arg::Component).collect(),
        },
        siblings: Vec::new(),
        style: Style::default(),
    }
}

/// `ComponentUtils.wrapInSquareBrackets`.
fn in_square_brackets(inner: &Component) -> Component {
    translatable("chat.square_brackets", [inner])
}

/// `CombatTracker.INTENTIONAL_GAME_DESIGN_STYLE`.
fn intentional_game_design_style() -> Style {
    Style {
        click_event: Some(ClickEvent {
            action: ClickAction::OpenUrl,
            value: "https://bugs.mojang.com/browse/MCPE-28723".to_owned(),
        }),
        hover_event: Some(HoverEvent::Text(Box::new(Component::literal("MCPE-28723")))),
        ..Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::damage_types::damage_type;
    use crate::loot::enchant::{enchant, new_stack, set_component};
    use serde_json::{json, Value};

    fn entry(kind: &str, damage: f32, fall_distance: f32) -> DeathEntry<'static> {
        DeathEntry {
            damage_type: damage_type(&format!("minecraft:{kind}")).unwrap(),
            damage,
            fall_distance,
            fall_location: None,
            attacker: None,
        }
    }

    fn by(mut entry: DeathEntry<'static>, name: &str, weapon: Option<&str>) -> DeathEntry<'static> {
        entry.attacker = Some(Attacker {
            entity_id: 7,
            name: Component::literal(name),
            weapon: weapon.map(Component::literal),
        });
        entry
    }

    fn at(mut entry: DeathEntry<'static>, location: &'static str) -> DeathEntry<'static> {
        entry.fall_location = Some(location);
        entry
    }

    fn message(entries: &[DeathEntry<'_>], credit: Option<&str>) -> Value {
        let credit = credit.map(Component::literal);
        death_message(&Component::literal("Alex"), entries, credit.as_ref()).to_json()
    }

    fn text(key: &str, args: &[&str]) -> Value {
        json!({"translate": key, "with": args})
    }

    #[test]
    fn plain_attack_messages() {
        assert_eq!(message(&[], None), text("death.attack.generic", &["Alex"]));
        assert_eq!(message(&[], Some("Steve")), text("death.attack.generic", &["Alex"]));
        let lava = [entry("lava", 4.0, 0.0)];
        assert_eq!(message(&lava, None), text("death.attack.lava", &["Alex"]));
        assert_eq!(message(&lava, Some("Steve")), text("death.attack.lava.player", &["Alex", "Steve"]));
        let hit = [by(entry("player_attack", 4.0, 0.0), "Steve", None)];
        assert_eq!(message(&hit, Some("Other")), text("death.attack.player", &["Alex", "Steve"]));
        let named = [by(entry("player_attack", 4.0, 0.0), "Steve", Some("[Axe]"))];
        assert_eq!(message(&named, None), text("death.attack.player.item", &["Alex", "Steve", "[Axe]"]));
        let blast = [by(entry("player_explosion", 9.0, 0.0), "Steve", None)];
        assert_eq!(message(&blast, None), text("death.attack.explosion.player", &["Alex", "Steve"]));
    }

    #[test]
    fn intentional_game_design_has_a_bracketed_link() {
        assert_eq!(
            message(&[entry("bad_respawn_point", 40.0, 0.0)], Some("Steve")),
            json!({"translate": "death.attack.badRespawnPoint.message", "with": ["Alex", {
                "translate": "chat.square_brackets",
                "with": [{"translate": "death.attack.badRespawnPoint.link"}],
                "clickEvent": {"action": "open_url", "value": "https://bugs.mojang.com/browse/MCPE-28723"},
                "hoverEvent": {"action": "show_text", "contents": "MCPE-28723"},
            }]})
        );
    }

    #[test]
    fn simple_falls() {
        // Five blocks or less is not significant.
        assert_eq!(message(&[entry("fall", 2.0, 5.0)], None), text("death.attack.fall", &["Alex"]));
        assert_eq!(
            message(&[entry("fall", 2.0, 5.0)], Some("Steve")),
            text("death.attack.fall.player", &["Alex", "Steve"])
        );
        assert_eq!(
            message(&[entry("fall", 20.0, 23.0)], Some("Steve")),
            text("death.fell.accident.generic", &["Alex"])
        );
        assert_eq!(
            message(&[at(entry("fall", 20.0, 23.0), "ladder")], None),
            text("death.fell.accident.ladder", &["Alex"])
        );
        // Only the type of the last entry selects the fall variants.
        assert_eq!(
            message(&[entry("fall", 5.0, 9.0), entry("stalagmite", 20.0, 23.0)], None),
            text("death.attack.stalagmite", &["Alex"])
        );
    }

    #[test]
    fn located_damage_counts_when_no_fall_is_long_enough() {
        let climb = |damage| [at(entry("magic", damage, 0.0), "vines"), entry("fall", 1.0, 4.0)];
        assert_eq!(message(&climb(5.0), None), text("death.attack.fall", &["Alex"]));
        assert_eq!(message(&climb(6.0), None), text("death.fell.killer", &["Alex"]));
    }

    #[test]
    fn falls_with_a_cause() {
        let fall = || entry("fall", 20.0, 23.0);
        // The entry before the fall is the significant one.
        assert_eq!(message(&[entry("lava", 4.0, 0.0), fall()], None), text("death.fell.killer", &["Alex"]));
        let pushed = [by(entry("player_attack", 1.0, 0.0), "Steve", None), fall()];
        assert_eq!(message(&pushed, None), text("death.fell.assist", &["Alex", "Steve"]));
        let armed = [by(entry("player_attack", 1.0, 0.0), "Steve", Some("[Axe]")), fall()];
        assert_eq!(message(&armed, None), text("death.fell.assist.item", &["Alex", "Steve", "[Axe]"]));

        // A fall caused by an entity (an ender pearl has none in 1.21, but the branch exists).
        let finish = |cause: &str, weapon| {
            [by(entry("player_attack", 1.0, 0.0), cause, None), by(fall(), "Steve", weapon)]
        };
        assert_eq!(message(&finish("Steve", None), None), text("death.fell.finish", &["Alex", "Steve"]));
        assert_eq!(
            message(&finish("Steve", Some("[Axe]")), None),
            text("death.fell.finish.item", &["Alex", "Steve", "[Axe]"])
        );
        assert_eq!(message(&finish("Zombie", None), None), text("death.fell.assist", &["Alex", "Zombie"]));
        let unattributed = [entry("lava", 4.0, 0.0), by(fall(), "Steve", None)];
        assert_eq!(message(&unattributed, None), text("death.fell.finish", &["Alex", "Steve"]));
    }

    #[test]
    fn longest_fall_wins_and_the_void_beats_it() {
        let entries = [
            by(entry("player_attack", 1.0, 0.0), "Steve", None),
            entry("fall", 10.0, 13.0),
            entry("lava", 4.0, 0.0),
            entry("fall", 3.0, 6.0),
        ];
        assert_eq!(message(&entries, None), text("death.fell.assist", &["Alex", "Steve"]));
        let entries = [
            by(entry("player_attack", 1.0, 0.0), "Steve", None),
            entry("fall", 10.0, 13.0),
            entry("out_of_world", 4.0, 0.0),
            entry("fall", 3.0, 6.0),
        ];
        // The entry before the void damage is itself a fall.
        assert_eq!(message(&entries, None), text("death.fell.accident.generic", &["Alex"]));
    }

    #[test]
    fn weapon_name_needs_a_custom_name_and_shows_brackets_and_rarity() {
        let mut sword = new_stack("minecraft:iron_sword").unwrap();
        assert!(weapon_display_name(&sword).unwrap().is_none());
        assert!(weapon_display_name(&ItemStack::empty()).unwrap().is_none());
        let name = Component::literal("Edge").to_nbt().encode_anonymous().unwrap();
        set_component(&mut sword, CUSTOM_NAME, name);
        let expected = |color: &str| {
            json!({"translate": "chat.square_brackets", "color": color,
                "with": [{"text": "", "italic": true, "extra": ["Edge"]}]})
        };
        let display = |stack: &ItemStack| weapon_display_name(stack).unwrap().unwrap().to_json();
        assert_eq!(display(&sword), expected("white"));
        enchant(&mut sword, "minecraft:sharpness", 1).unwrap();
        assert_eq!(display(&sword), expected("aqua"));
    }
}
