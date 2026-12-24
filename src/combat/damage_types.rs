// SPDX-License-Identifier: GPL-2.0-only
//! The 47 damage types of Java 1.21 (`DamageTypes.bootstrap`) as sent to the
//! client: definitions and network IDs come from the pinned configuration
//! registry packet, tag membership from the captured registry facts.

use super::damage_source::{DamageEffects, DamageScaling, DeathMessageType};
use crate::loot::facts::{facts, Kind};
use crate::nbt::Tag;
use crate::protocol::Reader;
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use std::sync::OnceLock;

/// One `DamageType` record with its registry key and network ID.
#[derive(Clone, Debug, PartialEq)]
pub struct DamageTypeFacts {
    pub name: String,
    pub network_id: i32,
    pub message_id: String,
    pub exhaustion: f32,
    pub scaling: DamageScaling,
    pub effects: DamageEffects,
    pub death_message_type: DeathMessageType,
}

impl DamageTypeFacts {
    /// `DamageSource.is(TagKey)`; the tag is written without `#`, for example
    /// `minecraft:bypasses_armor`. An unknown tag has no members.
    pub fn is(&self, tag: &str) -> bool {
        facts()
            .tag(Kind::DamageType, tag)
            .is_some_and(|members| members.contains(&self.name))
    }

    /// `Player.getHurtSound(DamageSource)`, that is `DamageEffects.sound()`.
    pub fn hurt_sound(&self) -> &'static str {
        match self.effects {
            DamageEffects::Hurt => "minecraft:entity.player.hurt",
            DamageEffects::Thorns => "minecraft:enchant.thorns.hit",
            DamageEffects::Drowning => "minecraft:entity.player.hurt_drown",
            DamageEffects::Burning => "minecraft:entity.player.hurt_on_fire",
            DamageEffects::Poking => "minecraft:entity.player.hurt_sweet_berry_bush",
            DamageEffects::Freezing => "minecraft:entity.player.hurt_freeze",
        }
    }
}

/// Look up a damage type by its full key, for example `minecraft:fall`.
pub fn damage_type(name: &str) -> Option<&'static DamageTypeFacts> {
    damage_types().iter().find(|kind| kind.name == name)
}

/// Every damage type in network ID order.
fn damage_types() -> &'static [DamageTypeFacts] {
    static TYPES: OnceLock<Vec<DamageTypeFacts>> = OnceLock::new();
    TYPES.get_or_init(|| {
        decode(include_str!("../../fixtures/configuration.json"))
            .expect("pinned 1.21 damage_type registry")
    })
}

#[derive(Deserialize)]
struct Capture {
    packets: Vec<CapturedPacket>,
}

#[derive(Deserialize)]
struct CapturedPacket {
    id: i32,
    payload: String,
}

/// Decode the `minecraft:damage_type` registry data packet of a capture.
fn decode(capture: &str) -> Result<Vec<DamageTypeFacts>> {
    let capture: Capture = serde_json::from_str(capture)?;
    for packet in capture.packets.iter().filter(|packet| packet.id == 0x07) {
        let payload = STANDARD.decode(&packet.payload)?;
        let mut reader = Reader::new(&payload);
        if reader.string(32767)? != "minecraft:damage_type" {
            continue;
        }
        let mut types = Vec::new();
        for network_id in 0..reader.varint()? {
            let name = reader.string(32767)?;
            ensure!(reader.bool()?, "{name} has no definition");
            let (definition, length) = Tag::decode_anonymous_prefix(reader.remaining())?;
            reader.bytes(length)?;
            types.push(
                definition_facts(name.clone(), network_id, &definition).with_context(|| name)?,
            );
        }
        reader.finish()?;
        return Ok(types);
    }
    bail!("damage_type registry is absent")
}

/// `DamageType.DIRECT_CODEC`, including its two optional members.
fn definition_facts(name: String, network_id: i32, tag: &Tag) -> Result<DamageTypeFacts> {
    let text = |key: &str| match tag.get(key) {
        None => Ok(None),
        Some(Tag::String(value)) => Ok(value.as_str()),
        Some(_) => bail!("{key} is not a string"),
    };
    let Some(Tag::Float(exhaustion)) = tag.get("exhaustion") else {
        bail!("exhaustion is not a float");
    };
    Ok(DamageTypeFacts {
        name,
        network_id,
        message_id: text("message_id")?.context("message_id is absent")?.to_owned(),
        exhaustion: *exhaustion,
        scaling: match text("scaling")? {
            Some("never") => DamageScaling::Never,
            Some("when_caused_by_living_non_player") => DamageScaling::WhenCausedByLivingNonPlayer,
            Some("always") => DamageScaling::Always,
            other => bail!("unknown scaling {other:?}"),
        },
        effects: match text("effects")? {
            None | Some("hurt") => DamageEffects::Hurt,
            Some("thorns") => DamageEffects::Thorns,
            Some("drowning") => DamageEffects::Drowning,
            Some("burning") => DamageEffects::Burning,
            Some("poking") => DamageEffects::Poking,
            Some("freezing") => DamageEffects::Freezing,
            other => bail!("unknown effects {other:?}"),
        },
        death_message_type: match text("death_message_type")? {
            None | Some("default") => DeathMessageType::Default,
            Some("fall_variants") => DeathMessageType::FallVariants,
            Some("intentional_game_design") => DeathMessageType::IntentionalGameDesign,
            other => bail!("unknown death_message_type {other:?}"),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn registry_matches_the_damage_type_bootstrap() {
        let types = damage_types();
        assert_eq!(types.len(), 47);
        // The captured facts list the same registry in the same order.
        let names: Vec<_> = types.iter().map(|kind| kind.name.clone()).collect();
        assert_eq!(names, facts().registries.damage_type);

        use DamageEffects as E;
        use DamageScaling as S;
        use DeathMessageType as M;
        let living = S::WhenCausedByLivingNonPlayer;
        for (name, id, message, exhaustion, scaling, effects, death) in [
            ("arrow", 0, "arrow", 0.1, living, E::Hurt, M::Default),
            ("bad_respawn_point", 1, "badRespawnPoint", 0.1, S::Always, E::Hurt, M::IntentionalGameDesign),
            ("campfire", 3, "inFire", 0.1, living, E::Burning, M::Default),
            ("drown", 6, "drown", 0.0, living, E::Drowning, M::Default),
            ("dry_out", 7, "dryout", 0.1, living, E::Hurt, M::Default),
            ("fall", 9, "fall", 0.0, living, E::Hurt, M::FallVariants),
            ("falling_anvil", 10, "anvil", 0.1, living, E::Hurt, M::Default),
            ("freeze", 16, "freeze", 0.0, living, E::Freezing, M::Default),
            ("on_fire", 29, "onFire", 0.0, living, E::Burning, M::Default),
            ("player_attack", 32, "player", 0.1, living, E::Hurt, M::Default),
            ("player_explosion", 33, "explosion.player", 0.1, S::Always, E::Hurt, M::Default),
            ("sonic_boom", 34, "sonic_boom", 0.0, S::Always, E::Hurt, M::Default),
            ("sweet_berry_bush", 39, "sweetBerryBush", 0.1, living, E::Poking, M::Default),
            ("thorns", 40, "thorns", 0.1, living, E::Thorns, M::Default),
            ("wither_skull", 46, "witherSkull", 0.1, living, E::Hurt, M::Default),
        ] {
            let expected = DamageTypeFacts {
                name: format!("minecraft:{name}"),
                network_id: id,
                message_id: message.to_owned(),
                exhaustion,
                scaling,
                effects,
                death_message_type: death,
            };
            assert_eq!(damage_type(&expected.name), Some(&expected));
        }
        assert_eq!(damage_type("minecraft:unknown"), None);
    }

    #[test]
    fn hurt_sounds_follow_damage_effects() {
        let sound = |name: &str| damage_type(name).unwrap().hurt_sound();
        assert_eq!(sound("minecraft:lava"), "minecraft:entity.player.hurt_on_fire");
        assert_eq!(sound("minecraft:thorns"), "minecraft:enchant.thorns.hit");
        assert_eq!(sound("minecraft:drown"), "minecraft:entity.player.hurt_drown");
        assert_eq!(sound("minecraft:freeze"), "minecraft:entity.player.hurt_freeze");
        assert_eq!(sound("minecraft:sweet_berry_bush"), "minecraft:entity.player.hurt_sweet_berry_bush");
        assert_eq!(sound("minecraft:fall"), "minecraft:entity.player.hurt");
    }

    #[test]
    fn tags_follow_the_vanilla_provider() {
        let is = |name: &str, tag: &str| damage_type(name).unwrap().is(tag);
        assert!(is("minecraft:fall", "minecraft:bypasses_armor"));
        assert!(!is("minecraft:lava", "minecraft:bypasses_armor"));
        // `#bypasses_armor` is nested in `#bypasses_shield`.
        assert!(is("minecraft:fall", "minecraft:bypasses_shield"));
        assert!(is("minecraft:out_of_world", "minecraft:always_most_significant_fall"));
        assert!(!is("minecraft:player_attack", "minecraft:no_knockback"));
        assert!(!is("minecraft:fall", "minecraft:bypasses_cooldown"));
    }

    /// The facts used by `is` hold exactly the tags of the pinned `UpdateTags` packet.
    #[test]
    fn tags_are_complete_against_the_configuration_capture() {
        let capture: Capture =
            serde_json::from_str(include_str!("../../fixtures/configuration.json")).unwrap();
        let packet = capture.packets.iter().find(|packet| packet.id == 0x0d).unwrap();
        let payload = STANDARD.decode(&packet.payload).unwrap();
        let mut reader = Reader::new(&payload);
        let mut wire = BTreeMap::new();
        for _ in 0..reader.varint().unwrap() {
            let registry = reader.string(32767).unwrap();
            for _ in 0..reader.varint().unwrap() {
                let tag = reader.string(32767).unwrap();
                let ids: Vec<i32> =
                    (0..reader.varint().unwrap()).map(|_| reader.varint().unwrap()).collect();
                if registry == "minecraft:damage_type" {
                    let names: BTreeSet<_> =
                        ids.iter().map(|id| damage_types()[*id as usize].name.clone()).collect();
                    wire.insert(tag, names);
                }
            }
        }
        assert!(!wire.is_empty());
        let known: BTreeMap<_, BTreeSet<_>> = facts()
            .tags
            .damage_type
            .iter()
            .map(|(tag, members)| (tag.clone(), members.iter().cloned().collect()))
            .collect();
        assert_eq!(wire, known);
    }
}
