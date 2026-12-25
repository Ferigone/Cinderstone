//! `getHoverName().getString()` of a stack with the server's default language,
//! and `Item.isValidRepairItem`. Both read `fixtures/item-names-1.21.json`,
//! which the original classes produced (`tools/anvil_result_generate.py`).
use crate::{
    effects::potions::POTIONS,
    inventory::{self, ItemStack},
    nbt::{JavaString, Tag},
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

const CUSTOM_NAME: i32 = 5;
const ITEM_NAME: i32 = 6;
const POTION_CONTENTS: i32 = 31;
const WRITTEN_BOOK_CONTENT: i32 = 34;
const LODESTONE_TRACKER: i32 = 44;
const PROFILE: i32 = 47;
const BASE_COLOR: i32 = 50;

const DYES: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray",
    "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black",
];

#[derive(Deserialize)]
struct Names {
    items: BTreeMap<String, String>,
    /// Item, then the potion, colour or state its component selects.
    variants: BTreeMap<String, BTreeMap<String, String>>,
    /// Translation keys that loot, trades and raids put into `item_name`.
    texts: BTreeMap<String, String>,
    repair: BTreeMap<String, Vec<String>>,
}

fn names() -> &'static Names {
    static NAMES: OnceLock<Names> = OnceLock::new();
    NAMES.get_or_init(|| {
        serde_json::from_str(include_str!("../fixtures/item-names-1.21.json")).expect("captured item names")
    })
}

fn path(stack: &ItemStack) -> Result<&'static str> {
    let id = inventory::item_name(stack.item_id).context("unknown item registry ID")?;
    Ok(id.strip_prefix("minecraft:").unwrap_or(id))
}

/// A text whose string needs an owner this server does not have: selectors,
/// scores, NBT paths, key binds and translations outside the captured names.
#[derive(Debug)]
pub struct UnsupportedText;
impl std::fmt::Display for UnsupportedText {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the text of an item name is neither literal nor a captured translation")
    }
}
impl std::error::Error for UnsupportedText {}

/// `ItemStack.getHoverName().getString()`.
pub fn hover_name(stack: &ItemStack) -> Result<JavaString> {
    for id in [CUSTOM_NAME, ITEM_NAME] {
        if let Some(bytes) = stack.effective_component_bytes(id) {
            let mut units = Vec::new();
            component_text(&Tag::decode_anonymous(bytes)?, 0, &mut units)?;
            return Ok(JavaString::from_utf16_lossless(units));
        }
    }
    Ok(item_name(stack)?.as_str().into())
}

/// `Component.getString()`: the content, then the siblings, without style.
fn component_text(tag: &Tag, depth: usize, units: &mut Vec<u16>) -> Result<(), UnsupportedText> {
    if depth > 128 {
        return Err(UnsupportedText);
    }
    let siblings = |values: &[Tag], units: &mut Vec<u16>| {
        values.iter().try_for_each(|value| {
            // NbtOps wraps the elements of a list of different types.
            let value = match value {
                Tag::Compound(fields) if fields.len() == 1 && fields[0].0 == "" => &fields[0].1,
                _ => value,
            };
            component_text(value, depth + 1, units)
        })
    };
    match tag {
        Tag::String(text) => units.extend(text.iter_units()),
        Tag::List { values, .. } if !values.is_empty() => siblings(values, units)?,
        Tag::Compound(_) => {
            match (tag.get("text"), tag.get("translate"), tag.get("with")) {
                (Some(Tag::String(text)), None, None) => units.extend(text.iter_units()),
                (None, Some(Tag::String(key)), None) => {
                    let text = key.as_str().and_then(|key| names().texts.get(key)).ok_or(UnsupportedText)?;
                    units.extend(text.encode_utf16());
                }
                _ => return Err(UnsupportedText),
            }
            match tag.get("extra") {
                None => {}
                Some(Tag::List { values, .. }) => siblings(values, units)?,
                Some(_) => return Err(UnsupportedText),
            }
        }
        _ => return Err(UnsupportedText),
    }
    Ok(())
}

/// `Item.getName(stack)`: the name without `custom_name` and `item_name`.
pub fn item_name(stack: &ItemStack) -> Result<String> {
    let item = path(stack)?;
    let variant = match item {
        "potion" | "splash_potion" | "lingering_potion" | "tipped_arrow" => stack
            .component_value(POTION_CONTENTS)?
            .and_then(|value| value["potionId"].as_u64())
            .map(|id| POTIONS.get(id as usize).context("unknown potion"))
            .transpose()?
            .map(|potion| potion.key.trim_start_matches("minecraft:")),
        // ByIdMap.OutOfBoundsStrategy.ZERO
        "shield" => stack
            .component_value(BASE_COLOR)?
            .map(|value| DYES[value.as_u64().and_then(|id| usize::try_from(id).ok()).filter(|id| *id < 16).unwrap_or(0)]),
        "compass" => stack.effective_component_bytes(LODESTONE_TRACKER).map(|_| "lodestone"),
        "player_head" => {
            if let Some(owner) = stack.component_value(PROFILE)?.as_ref().and_then(|value| value["name"].as_str()) {
                return Ok(names().variants[item]["named"].replace("%s", owner));
            }
            None
        }
        "written_book" => {
            let content = stack.component_value(WRITTEN_BOOK_CONTENT)?;
            if let Some(title) = content.as_ref().and_then(|value| value["rawTitle"].as_str()) {
                if !crate::workstations::anvil::is_blank(&title.into()) {
                    return Ok(title.to_owned());
                }
            }
            None
        }
        _ => None,
    };
    match variant {
        Some(variant) => names().variants[item].get(variant),
        None => names().items.get(item),
    }
    .cloned()
    .with_context(|| format!("item {item} has no captured name"))
}

/// `Item.isValidRepairItem(stack, addition)`: tier, armour material, planks of a
/// shield, membranes of elytra and breeze rods of a mace.
pub fn is_valid_repair_item(stack: &ItemStack, addition: &ItemStack) -> Result<bool> {
    if addition.is_empty() {
        return Ok(false);
    }
    let addition = path(addition)?;
    Ok(names().repair.get(path(stack)?).is_some_and(|materials| materials.iter().any(|item| item == addition)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inventory::Component, protocol::Writer};

    fn item(name: &str) -> ItemStack {
        ItemStack::new(crate::item_use::item_id(name).unwrap(), 1).unwrap()
    }
    fn with(name: &str, type_id: i32, data: Writer) -> ItemStack {
        let mut stack = item(name);
        stack.components.push(Component { type_id, data: data.into_inner() });
        stack
    }

    #[test]
    fn every_item_has_a_name() {
        for id in 1..names().items.len() as i32 {
            assert!(!item_name(&ItemStack::new(id, 1).unwrap()).unwrap().is_empty());
        }
        assert_eq!(item_name(&item("leather_helmet")).unwrap(), "Leather Cap");
        assert_eq!(item_name(&item("carrot_on_a_stick")).unwrap(), "Carrot on a Stick");
    }

    #[test]
    fn a_component_selects_the_name() {
        let mut water = Writer::new();
        water.bool(true).varint(0).bool(false).varint(0);
        assert_eq!(item_name(&with("splash_potion", POTION_CONTENTS, water)).unwrap(), "Splash Water Bottle");
        for (color, name) in [(3, "Light Blue Shield"), (15, "Black Shield"), (16, "White Shield")] {
            let mut data = Writer::new();
            data.varint(color);
            assert_eq!(item_name(&with("shield", BASE_COLOR, data)).unwrap(), name);
        }
        for (title, name) in [("Diary", "Diary"), (" ", "Written Book")] {
            let mut data = Writer::new();
            data.string(title).bool(false).string("Alex").varint(0).varint(0).bool(true);
            assert_eq!(item_name(&with("written_book", WRITTEN_BOOK_CONTENT, data)).unwrap(), name);
        }
    }

    #[test]
    fn a_name_keeps_its_text_and_loses_its_style() {
        let name = |tag: &Tag| {
            let mut stack = item("dirt");
            stack.components.push(Component { type_id: ITEM_NAME, data: tag.encode_network_anonymous().unwrap() });
            hover_name(&stack)
        };
        let field = |key: &str, value: Tag| (JavaString::from(key), value);
        // An unpaired surrogate survives.
        let tag = Tag::Compound(vec![
            field("text", Tag::String(JavaString::from_utf16_lossless(vec![0xd800]))),
            field("bold", Tag::Byte(1)),
            field("extra", Tag::List { element_type: 8, values: vec![Tag::String("tail".into())] }),
        ]);
        assert_eq!(name(&tag).unwrap().iter_units().collect::<Vec<_>>(), [0xd800, 116, 97, 105, 108]);
        let tag = Tag::Compound(vec![field("translate", Tag::String("filled_map.monument".into()))]);
        assert_eq!(name(&tag).unwrap(), JavaString::from("Ocean Explorer Map"));
        for key in ["translate", "keybind", "selector"] {
            let tag = Tag::Compound(vec![field(key, Tag::String("key.jump".into()))]);
            assert!(name(&tag).unwrap_err().is::<UnsupportedText>());
        }
        assert_eq!(hover_name(&item("dirt")).unwrap(), JavaString::from("Dirt"));
    }

    #[test]
    fn repair_materials_follow_the_item_class() {
        for (base, addition, valid) in [
            ("shield", "cherry_planks", true),
            ("shield", "shield", false),
            ("wooden_axe", "crimson_planks", true),
            ("wooden_axe", "stick", false),
            ("stone_hoe", "blackstone", true),
            ("stone_hoe", "stone", false),
            ("golden_horse_armor", "gold_ingot", true),
            ("bow", "string", false),
        ] {
            assert_eq!(is_valid_repair_item(&item(base), &item(addition)).unwrap(), valid, "{base} {addition}");
        }
        assert!(!is_valid_repair_item(&item("shield"), &ItemStack::empty()).unwrap());
    }
}
