// SPDX-License-Identifier: GPL-2.0-only
//! `EffectCommands` grammar and feedback; the host owns the effects.
//! The command result is the number of changed entities, so 1 for one player.
use super::{
    arguments::{ArgumentNetworkInfo, ArgumentType, ArgumentValue, BoolArgumentType, IntegerArgumentType},
    dispatcher::{ArgumentBuilder, CommandContext, CommandDispatcher},
    exception::{built_in, CommandArg, CommandMessage, CommandSyntaxException},
    msg_command::OnlinePlayerArgument,
    simple_arguments::java_uuid_from_string,
    string_reader::StringReader,
    suggestion::{SuggestionError, Suggestions, SuggestionsBuilder},
};
use crate::{
    components::text::{Arg, Component, Contents, Primitive},
    server_recipe_book::RecipeId,
};
use std::{cell::RefCell, rc::Rc};

/// `BuiltInRegistries.MOB_EFFECT` in ID order.
pub const EFFECT_KEYS: [&str; 39] = [
    "minecraft:speed",
    "minecraft:slowness",
    "minecraft:haste",
    "minecraft:mining_fatigue",
    "minecraft:strength",
    "minecraft:instant_health",
    "minecraft:instant_damage",
    "minecraft:jump_boost",
    "minecraft:nausea",
    "minecraft:regeneration",
    "minecraft:resistance",
    "minecraft:fire_resistance",
    "minecraft:water_breathing",
    "minecraft:invisibility",
    "minecraft:blindness",
    "minecraft:night_vision",
    "minecraft:hunger",
    "minecraft:weakness",
    "minecraft:poison",
    "minecraft:wither",
    "minecraft:health_boost",
    "minecraft:absorption",
    "minecraft:saturation",
    "minecraft:glowing",
    "minecraft:levitation",
    "minecraft:luck",
    "minecraft:unluck",
    "minecraft:slow_falling",
    "minecraft:conduit_power",
    "minecraft:dolphins_grace",
    "minecraft:bad_omen",
    "minecraft:hero_of_the_village",
    "minecraft:darkness",
    "minecraft:trial_omen",
    "minecraft:raid_omen",
    "minecraft:wind_charged",
    "minecraft:weaving",
    "minecraft:oozing",
    "minecraft:infested",
];
/// `MobEffect.isInstantenous`: instant_health, instant_damage and saturation.
const INSTANTANEOUS: [i32; 3] = [5, 6, 22];
/// `MobEffectInstance.INFINITE_DURATION`.
pub const INFINITE: i32 = -1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// `None` is the executing player.
    pub target: Option<String>,
    pub operation: Operation,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// `new MobEffectInstance(effect, duration, amplifier, false, visible)`, so
    /// the icon is shown exactly when the particles are.
    Give {
        effect: i32,
        key: &'static str,
        /// In ticks, or `INFINITE`.
        duration: i32,
        amplifier: i32,
        visible: bool,
    },
    ClearAll,
    Clear {
        effect: i32,
        key: &'static str,
    },
}
#[derive(Clone)]
struct Source {
    permission: u8,
    action: Rc<RefCell<Option<Action>>>,
}
fn source(permission: u8) -> Source {
    Source { permission, action: Rc::new(RefCell::new(None)) }
}

/// `EntityArgument.entity()` and `entities()` with online names only.
pub(super) struct EntityArgument {
    pub(super) single: bool,
    pub(super) names: Vec<String>,
}
impl EntityArgument {
    fn players(&self) -> OnlinePlayerArgument {
        OnlinePlayerArgument { names: self.names.clone() }
    }
}
impl ArgumentType for EntityArgument {
    type Value = String;
    fn network_info(&self) -> Option<ArgumentNetworkInfo> {
        Some(ArgumentNetworkInfo { registry_id: 6, template: vec![u8::from(self.single)] })
    }
    fn parse(&self, reader: &mut StringReader) -> Result<String, CommandSyntaxException> {
        if reader.remaining().starts_with('@') {
            return self.players().parse(reader);
        }
        let start = reader.cursor();
        let name = reader.read_string()?;
        // EntitySelectorParser.parseNameOrUUID.
        if name.is_empty() || (name.encode_utf16().count() > 16 && !is_uuid(&name)) {
            reader.set_cursor(start);
            return Err(built_in::simple("argument.entity.invalid", reader.units(), start));
        }
        Ok(name)
    }
    fn list_suggestions<S>(
        &self,
        context: &CommandContext<S>,
        builder: &mut SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxException> {
        ArgumentType::list_suggestions(&self.players(), context, builder)
    }
}
fn is_uuid(name: &str) -> bool {
    java_uuid_from_string(&name.encode_utf16().collect::<Vec<_>>()).is_some()
}
/// Targets that need an entity resolver.
pub(super) fn is_selector_or_uuid(name: &str) -> bool {
    name.starts_with('@') || is_uuid(name)
}

/// `ResourceLocation.read`. Like the original it accepts an empty path.
pub(super) fn read_resource_location(reader: &mut StringReader) -> Result<String, CommandSyntaxException> {
    let start = reader.cursor();
    let raw: String = reader
        .remaining()
        .chars()
        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_:/.-".contains(*c))
        .collect();
    match RecipeId::parse(&raw) {
        Ok(id) => {
            reader.set_cursor(start + raw.len());
            Ok(id.as_str().to_owned())
        }
        Err(_) => Err(built_in::simple("argument.id.invalid", reader.units(), start)),
    }
}

/// `ResourceArgument`: the value is the registry ID of the element.
pub(super) struct ResourceArgument {
    pub(super) registry: &'static str,
    /// The keys in registry ID order.
    pub(super) keys: Vec<&'static str>,
}
impl ArgumentType for ResourceArgument {
    type Value = i32;
    fn network_info(&self) -> Option<ArgumentNetworkInfo> {
        // A VarInt length and the registry key; every registry here fits one length byte.
        let mut template = vec![self.registry.len() as u8];
        template.extend_from_slice(self.registry.as_bytes());
        Some(ArgumentNetworkInfo { registry_id: 45, template })
    }
    fn parse(&self, reader: &mut StringReader) -> Result<i32, CommandSyntaxException> {
        let key = read_resource_location(reader)?;
        if let Some(id) = self.keys.iter().position(|candidate| *candidate == key) {
            return Ok(id as i32);
        }
        Err(CommandSyntaxException::with_context(
            CommandMessage::new(
                "argument.resource.not_found",
                vec![CommandArg::String(key), CommandArg::String(self.registry.to_owned())],
            ),
            reader.units(),
            reader.cursor(),
        ))
    }
    /// `SharedSuggestionProvider.suggestResource`.
    fn list_suggestions<S>(
        &self,
        _: &CommandContext<S>,
        builder: &mut SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxException> {
        let typed = builder.remaining_lower_case();
        let matches = |text: &str| {
            text.starts_with(&typed)
                || text.char_indices().any(|(i, c)| matches!(c, '_' | '.') && text[i + 1..].starts_with(&typed))
        };
        for key in &self.keys {
            let whole = typed.contains(':');
            let (namespace, path) = key.split_once(':').unwrap_or(("minecraft", key));
            if (whole && matches(key)) || (!whole && (matches(namespace) || matches(path))) {
                builder.suggest(key);
            }
        }
        Ok(builder.build())
    }
}

fn integer(context: &CommandContext<Source>, name: &str) -> Option<i32> {
    match context.argument(name) {
        Some(ArgumentValue::Integer(value)) => Some(*value),
        _ => None,
    }
}
fn effect(context: &CommandContext<Source>) -> Option<(i32, &'static str)> {
    integer(context, "effect").map(|id| (id, EFFECT_KEYS[id as usize]))
}
fn record(context: &CommandContext<Source>, operation: Operation) -> Result<i32, CommandSyntaxException> {
    let target = match context.argument("targets") {
        Some(ArgumentValue::String(name)) => Some(name.clone()),
        _ => None,
    };
    *context.source().action.borrow_mut() = Some(Action { target, operation });
    Ok(1)
}
fn clear(context: &CommandContext<Source>) -> Result<i32, CommandSyntaxException> {
    let operation = effect(context).map_or(Operation::ClearAll, |(effect, key)| Operation::Clear { effect, key });
    record(context, operation)
}
/// The tick count of `giveEffect`; an instantaneous effect counts ticks, not seconds.
fn give_duration(effect: i32, seconds: Option<i32>) -> i32 {
    match (seconds, INSTANTANEOUS.contains(&effect)) {
        (Some(value), true) => value,
        (Some(INFINITE), false) => INFINITE,
        (Some(value), false) => value * 20,
        (None, true) => 1,
        (None, false) => 600,
    }
}
fn give(context: &CommandContext<Source>, seconds: Option<i32>) -> Result<i32, CommandSyntaxException> {
    let (effect, key) = effect(context).expect("registered effect");
    let hide = matches!(context.argument("hideParticles"), Some(ArgumentValue::Bool(true)));
    let operation = Operation::Give {
        effect,
        key,
        duration: give_duration(effect, seconds),
        amplifier: integer(context, "amplifier").unwrap_or(0),
        visible: !hide,
    };
    record(context, operation)
}
fn dispatcher(names: &[String]) -> CommandDispatcher<Source> {
    let targets = || Rc::new(EntityArgument { single: false, names: names.to_vec() });
    let effects = || Rc::new(ResourceArgument { registry: "minecraft:mob_effect", keys: EFFECT_KEYS.to_vec() });
    // `seconds` and `infinite` have the same optional tail.
    let timed = |builder: ArgumentBuilder<Source>, infinite: bool| {
        let run = Rc::new(move |context: &CommandContext<Source>| {
            give(context, if infinite { Some(INFINITE) } else { integer(context, "seconds") })
        });
        builder.executes(run.clone()).then(
            ArgumentBuilder::argument("amplifier", Rc::new(IntegerArgumentType::new(0, 255)))
                .executes(run.clone())
                .then(ArgumentBuilder::argument("hideParticles", Rc::new(BoolArgumentType)).executes(run)),
        )
    };
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(
        ArgumentBuilder::literal("effect")
            .requires(Rc::new(|source: &Source| source.permission >= 2))
            .then(
                ArgumentBuilder::literal("clear").executes(Rc::new(clear)).then(
                    ArgumentBuilder::argument("targets", targets())
                        .executes(Rc::new(clear))
                        .then(ArgumentBuilder::argument("effect", effects()).executes(Rc::new(clear))),
                ),
            )
            .then(
                ArgumentBuilder::literal("give").then(
                    ArgumentBuilder::argument("targets", targets()).then(
                        ArgumentBuilder::argument("effect", effects())
                            .executes(Rc::new(|context: &CommandContext<Source>| give(context, None)))
                            .then(timed(
                                ArgumentBuilder::argument("seconds", Rc::new(IntegerArgumentType::new(1, 1_000_000))),
                                false,
                            ))
                            .then(timed(ArgumentBuilder::literal("infinite"), true)),
                    ),
                ),
            ),
    );
    dispatcher
}

#[derive(Debug)]
pub enum EffectError {
    Syntax(CommandSyntaxException),
    /// A selector or a UUID, which has no target resolver yet.
    UnsupportedTarget,
}
pub fn parse(input: &str, permission: u8) -> Result<Action, EffectError> {
    let source = source(permission);
    dispatcher(&[]).execute_str(input, &source).map_err(EffectError::Syntax)?;
    let action = source.action.borrow_mut().take().expect("executed effect");
    if action.target.as_deref().is_some_and(is_selector_or_uuid) {
        return Err(EffectError::UnsupportedTarget);
    }
    Ok(action)
}
pub fn suggestions(input: &str, permission: u8, names: &[String]) -> Result<Suggestions, SuggestionError> {
    let dispatcher = dispatcher(names);
    dispatcher.completion_suggestions_at_end(&dispatcher.parse(input, &source(permission)))
}

pub(super) fn translatable(key: &str, args: Vec<Arg>) -> Component {
    Component {
        contents: Contents::Translatable { key: key.into(), fallback: None, args },
        siblings: vec![],
        style: Default::default(),
    }
}
/// The raw message of a syntax error, with its typed arguments. The red style
/// of `sendFailure` and the separate context line belong to the host.
pub fn syntax_failure(error: &CommandSyntaxException) -> Component {
    let message = error.raw_message();
    let args = message.args.iter().map(|arg| {
        Arg::Primitive(match arg {
            CommandArg::String(value) => Primitive::Str(value.clone()),
            CommandArg::Integer(value) => Primitive::Int(*value),
            CommandArg::Long(value) => Primitive::Long(*value),
            CommandArg::Float(value) => Primitive::Float(*value),
            CommandArg::Double(value) => Primitive::Double(*value),
        })
    });
    translatable(message.key, args.collect())
}

/// `MobEffect.getDisplayName`.
fn effect_name(key: &str) -> Arg {
    Arg::Component(translatable(&format!("effect.{}", key.replace(':', ".")), vec![]))
}
/// Sent to the administrators as well. `target` is the display name and
/// `duration` the one of the action, in ticks.
pub fn give_success(key: &str, target: Component, duration: i32) -> Component {
    translatable(
        "commands.effect.give.success.single",
        vec![effect_name(key), Arg::Component(target), Arg::Primitive(Primitive::Int(duration / 20))],
    )
}
/// Sent to the administrators as well.
pub fn clear_all_success(target: Component) -> Component {
    translatable("commands.effect.clear.everything.success.single", vec![Arg::Component(target)])
}
/// Sent to the administrators as well.
pub fn clear_success(key: &str, target: Component) -> Component {
    translatable("commands.effect.clear.specific.success.single", vec![effect_name(key), Arg::Component(target)])
}
/// The failure when the operation changed nothing.
pub fn failure(operation: &Operation) -> Component {
    let key = match operation {
        Operation::Give { .. } => "commands.effect.give.failed",
        Operation::ClearAll => "commands.effect.clear.everything.failed",
        Operation::Clear { .. } => "commands.effect.clear.specific.failed",
    };
    translatable(key, vec![])
}

/// Vanilla permission-2 packet of a tree that holds only `/effect`.
#[cfg(test)]
pub(crate) const VANILLA_TREE: &str = "0e000101010202030665666665637405010405636c656172010105046769766506010607746172676574730600020107077461726765747306000600066566666563742d146d696e6563726166743a6d6f625f65666665637406020809066566666563742d146d696e6563726166743a6d6f625f65666665637406010a077365636f6e6473030300000001000f424005010b08696e66696e69746506010c09616d706c6966696572030300000000000000ff06010d09616d706c6966696572030300000000000000ff06000d686964655061727469636c65730006000d686964655061727469636c65730000";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::tree_packet::{encode_commands_packet, usable_tree};
    use serde_json::json;

    fn bob(operation: Operation) -> Action {
        Action { target: Some("Bob".into()), operation }
    }
    fn given(effect: i32, duration: i32, amplifier: i32, visible: bool) -> Action {
        bob(Operation::Give { effect, key: EFFECT_KEYS[effect as usize], duration, amplifier, visible })
    }

    #[test]
    fn keys_and_instantaneous_ids_equal_the_captured_registry() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../../fixtures/connection-mob-effects-1.21.json")).unwrap();
        let entries = file["entries"].as_array().unwrap();
        assert_eq!(entries.len(), EFFECT_KEYS.len());
        for (id, entry) in entries.iter().enumerate() {
            assert_eq!(entry["id"], id);
            assert_eq!(entry["name"], EFFECT_KEYS[id]);
        }
        let facts: serde_json::Value =
            serde_json::from_str(include_str!("../../fixtures/loot-registry-facts-1.21.json")).unwrap();
        let mut expected: Vec<&str> =
            facts["instant_mob_effects"].as_array().unwrap().iter().map(|name| name.as_str().unwrap()).collect();
        let mut actual = INSTANTANEOUS.map(|id| EFFECT_KEYS[id as usize]).to_vec();
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    // The actions below are the arguments the original passed to LivingEntity.
    #[test]
    fn every_branch_gives_its_action() {
        let action = |input: &str| parse(input, 2).unwrap();
        assert_eq!(action("effect clear"), Action { target: None, operation: Operation::ClearAll });
        assert_eq!(action("effect clear Bob"), bob(Operation::ClearAll));
        let speed = Operation::Clear { effect: 0, key: "minecraft:speed" };
        assert_eq!(action("effect clear Bob speed"), bob(speed));
        assert_eq!(action("effect clear \"Bob\" minecraft:speed"), bob(speed));
        assert_eq!(action("effect give Bob speed"), given(0, 600, 0, true));
        assert_eq!(action("effect give Bob :speed 30"), given(0, 600, 0, true));
        assert_eq!(action("effect give Bob luck 1 0 false"), given(25, 20, 0, true));
        assert_eq!(action("effect give Bob luck 1000000 255 true"), given(25, 20_000_000, 255, false));
        assert_eq!(action("effect give Bob infested infinite"), given(38, INFINITE, 0, true));
        assert_eq!(action("effect give Bob infested infinite 3"), given(38, INFINITE, 3, true));
        assert_eq!(action("effect give Bob infested infinite 3 true"), given(38, INFINITE, 3, false));
        assert_eq!(action("effect give Bob infested infinite 3 false"), given(38, INFINITE, 3, true));
        assert_eq!(action("effect give Bob instant_health"), given(5, 1, 0, true));
        assert_eq!(action("effect give Bob instant_damage 30 2"), given(6, 30, 2, true));
        assert_eq!(action("effect give Bob minecraft:saturation infinite"), given(22, INFINITE, 0, true));
        for (id, key) in EFFECT_KEYS.iter().enumerate() {
            let expected = bob(Operation::Clear { effect: id as i32, key });
            assert_eq!(action(&format!("effect clear Bob {key}")), expected);
        }
    }

    #[test]
    fn syntax_errors_have_the_original_component_and_cursor() {
        let unknown = |found: &str| {
            json!({"translate":"argument.resource.not_found","with":[found,"minecraft:mob_effect"]})
        };
        let plain = |key: &str| json!({ "translate": key });
        for (input, cursor, component) in [
            ("effect give Bob speed 0", 22, json!({"translate":"argument.integer.low","with":[1,0]})),
            ("effect give Bob speed 1000001", 22, json!({"translate":"argument.integer.big","with":[1000000,1000001]})),
            ("effect give Bob speed 5 -1", 24, json!({"translate":"argument.integer.low","with":[0,-1]})),
            ("effect give Bob speed 5 256", 24, json!({"translate":"argument.integer.big","with":[255,256]})),
            ("effect give Bob speed 5 1 yes", 26, json!({"translate":"parsing.bool.invalid","with":["yes"]})),
            ("effect give Bob speed 5 1 true x", 31, plain("command.unknown.argument")),
            ("effect give Bob speed inf", 22, plain("parsing.int.expected")),
            ("effect give Bob nope", 20, unknown("minecraft:nope")),
            ("effect give Bob mod:speed 5", 25, unknown("mod:speed")),
            ("effect give Bob Speed", 16, unknown("minecraft:")),
            ("effect give Bob a:b:c", 16, plain("argument.id.invalid")),
            ("effect give Bob", 15, plain("command.unknown.command")),
            ("effect give", 11, plain("command.unknown.command")),
            ("effect", 6, plain("command.unknown.command")),
            ("effect take", 7, plain("command.unknown.argument")),
            ("effect clear \"\" speed", 13, plain("argument.entity.invalid")),
            ("effect clear Abcdefghijklmnopq", 13, plain("argument.entity.invalid")),
            ("effect clear  Bob", 13, plain("argument.entity.invalid")),
            ("effect clear Bob nope", 21, unknown("minecraft:nope")),
        ] {
            let Err(EffectError::Syntax(error)) = parse(input, 2) else { panic!("{input}") };
            assert_eq!((error.cursor(), syntax_failure(&error).to_json()), (cursor, component), "{input}");
        }
    }

    #[test]
    fn permission_and_unsupported_targets() {
        for input in ["effect clear", "effect give Bob speed"] {
            assert!(parse(input, 2).is_ok());
            let Err(EffectError::Syntax(error)) = parse(input, 1) else { panic!("{input}") };
            assert_eq!(error.raw_message().key, "command.unknown.command");
        }
        for target in ["@e", "@s", "00000000-0000-0000-0000-000000000000", "1-1-1-1-1"] {
            for input in [format!("effect clear {target}"), format!("effect give {target} speed 5")] {
                assert!(matches!(parse(&input, 2), Err(EffectError::UnsupportedTarget)), "{input}");
            }
        }
    }

    #[test]
    fn command_tree_equals_the_original_packet() {
        let packet = |permission| {
            let dispatcher = dispatcher(&[]);
            let (tree, root) = usable_tree(dispatcher.tree(), dispatcher.root(), &source(permission));
            let bytes = encode_commands_packet(&tree, root).unwrap();
            bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        };
        assert_eq!(packet(1), "01000000");
        assert_eq!(packet(2), VANILLA_TREE);
    }

    #[test]
    fn suggestions_equal_the_original() {
        let suggest = |input: &str, permission| {
            let found = suggestions(input, permission, &["Ann".into(), "Bob".into()]).unwrap();
            let texts = found.list().iter().map(|s| s.text().to_owned()).collect::<Vec<_>>();
            (found.range().start(), found.range().end(), texts)
        };
        let mut all = EFFECT_KEYS.to_vec();
        all.sort_unstable();
        let s = [
            "minecraft:saturation",
            "minecraft:slow_falling",
            "minecraft:slowness",
            "minecraft:speed",
            "minecraft:strength",
        ];
        for (input, start, end, texts) in [
            ("effect ", 7, 7, &["clear", "give"][..]),
            ("effect g", 7, 8, &["give"]),
            ("effect give B", 12, 13, &["Bob"]),
            ("effect give Bob ", 16, 16, &all),
            ("effect give Bob MINE", 16, 20, &all),
            ("effect give Bob s", 16, 17, &s),
            ("effect give Bob minecraft:s", 16, 27, &s),
            ("effect give Bob boost", 16, 21, &["minecraft:health_boost", "minecraft:jump_boost"]),
            ("effect clear Bob omen", 17, 21, &["minecraft:bad_omen", "minecraft:raid_omen", "minecraft:trial_omen"]),
            ("effect give Bob speed ", 22, 22, &["infinite"]),
            ("effect give Bob speed 5 1 ", 26, 26, &["false", "true"]),
            ("effect give Bob speed infinite 1 t", 33, 34, &["true"]),
        ] {
            let texts = texts.iter().map(|text| text.to_string()).collect::<Vec<_>>();
            assert_eq!(suggest(input, 2), (start, end, texts), "{input}");
        }
        assert!(suggest("effect ", 1).2.is_empty());
    }

    #[test]
    fn feedback_equals_the_original() {
        let name = || Component::literal("Bob");
        assert_eq!(
            give_success("minecraft:speed", name(), 600).to_json(),
            json!({"translate":"commands.effect.give.success.single",
                "with":[{"translate":"effect.minecraft.speed"},"Bob",30]})
        );
        // An instantaneous effect counts ticks and infinity is -1: both show 0.
        for (duration, shown) in [(1, 0), (30, 1), (INFINITE, 0), (20_000_000, 1_000_000)] {
            assert_eq!(give_success("minecraft:luck", name(), duration).to_json()["with"][2], shown);
        }
        assert_eq!(
            clear_all_success(name()).to_json(),
            json!({"translate":"commands.effect.clear.everything.success.single","with":["Bob"]})
        );
        assert_eq!(
            clear_success("minecraft:unluck", name()).to_json(),
            json!({"translate":"commands.effect.clear.specific.success.single",
                "with":[{"translate":"effect.minecraft.unluck"},"Bob"]})
        );
        for (input, key) in [
            ("effect give Bob speed", "commands.effect.give.failed"),
            ("effect clear Bob", "commands.effect.clear.everything.failed"),
            ("effect clear Bob speed", "commands.effect.clear.specific.failed"),
        ] {
            assert_eq!(failure(&parse(input, 2).unwrap().operation).to_json(), json!({ "translate": key }));
        }
    }
}
