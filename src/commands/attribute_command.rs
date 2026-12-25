// SPDX-License-Identifier: GPL-2.0-only
//! `AttributeCommand` grammar and feedback; the host owns the attribute map.
//! Its feedback goes to the source only.
use super::{
    arguments::{ArgumentNetworkInfo, ArgumentType, ArgumentValue, DoubleArgumentType},
    dispatcher::{ArgumentBuilder, CommandContext, CommandDispatcher},
    effect_command::{is_selector_or_uuid, read_resource_location, translatable, EntityArgument, ResourceArgument},
    exception::CommandSyntaxException,
    string_reader::StringReader,
    suggestion::{SuggestionError, Suggestions},
};
use crate::{
    components::text::{Arg, Component, Primitive},
    effects::{attribute_instance::Operation as ModifierOperation, definitions::BUILTIN_ATTRIBUTE_SPECS},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub target: String,
    /// The registry ID of the attribute.
    pub attribute: i32,
    pub key: &'static str,
    pub operation: Operation,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    Get { scale: f64 },
    BaseGet { scale: f64 },
    /// The value is stored as given; only the computed value is clamped.
    BaseSet { value: f64 },
    /// Adds a permanent modifier; fails when the ID is already present.
    ModifierAdd { id: String, amount: f64, operation: ModifierOperation },
    ModifierRemove { id: String },
    ModifierGet { id: String, scale: f64 },
}
#[derive(Clone)]
struct Source {
    permission: u8,
    action: Rc<RefCell<Option<Action>>>,
}
fn source(permission: u8) -> Source {
    Source { permission, action: Rc::new(RefCell::new(None)) }
}

/// `ResourceLocationArgument.id()`.
struct IdArgument;
impl ArgumentType for IdArgument {
    type Value = String;
    fn network_info(&self) -> Option<ArgumentNetworkInfo> {
        Some(ArgumentNetworkInfo { registry_id: 35, template: vec![] })
    }
    fn parse(&self, reader: &mut StringReader) -> Result<String, CommandSyntaxException> {
        read_resource_location(reader)
    }
}

fn string(context: &CommandContext<Source>, name: &str) -> String {
    match context.argument(name) {
        Some(ArgumentValue::String(value)) => value.clone(),
        _ => unreachable!("registered {name}"),
    }
}
fn double(context: &CommandContext<Source>, name: &str) -> Option<f64> {
    match context.argument(name) {
        Some(ArgumentValue::Double(value)) => Some(*value),
        _ => None,
    }
}
fn scale(context: &CommandContext<Source>) -> f64 {
    double(context, "scale").unwrap_or(1.0)
}
fn value(context: &CommandContext<Source>) -> f64 {
    double(context, "value").expect("registered value")
}
type Run = Rc<dyn Fn(&CommandContext<Source>) -> Result<i32, CommandSyntaxException>>;
fn run(operation: impl Fn(&CommandContext<Source>) -> Operation + 'static) -> Run {
    Rc::new(move |context| {
        let Some(ArgumentValue::Integer(attribute)) = context.argument("attribute") else {
            unreachable!("registered attribute")
        };
        *context.source().action.borrow_mut() = Some(Action {
            target: string(context, "target"),
            attribute: *attribute,
            key: BUILTIN_ATTRIBUTE_SPECS[*attribute as usize].name,
            operation: operation(context),
        });
        Ok(1)
    })
}
fn number(name: &str) -> ArgumentBuilder<Source> {
    ArgumentBuilder::argument(name, Rc::new(DoubleArgumentType::new(-f64::MAX, f64::MAX)))
}
/// A node that also takes an optional `scale`.
fn scaled(builder: ArgumentBuilder<Source>, run: Run) -> ArgumentBuilder<Source> {
    builder.executes(run.clone()).then(number("scale").executes(run))
}
fn dispatcher(names: &[String]) -> CommandDispatcher<Source> {
    let id = || ArgumentBuilder::argument("id", Rc::new(IdArgument));
    let mut amount = number("value");
    for (name, operation) in [
        ("add_value", ModifierOperation::AddValue),
        ("add_multiplied_base", ModifierOperation::AddMultipliedBase),
        ("add_multiplied_total", ModifierOperation::AddMultipliedTotal),
    ] {
        amount = amount.then(ArgumentBuilder::literal(name).executes(run(move |context| {
            Operation::ModifierAdd { id: string(context, "id"), amount: value(context), operation }
        })));
    }
    let get = scaled(ArgumentBuilder::literal("get"), run(|context| Operation::Get { scale: scale(context) }));
    let base = ArgumentBuilder::literal("base")
        .then(
            ArgumentBuilder::literal("set")
                .then(number("value").executes(run(|context| Operation::BaseSet { value: value(context) }))),
        )
        .then(scaled(ArgumentBuilder::literal("get"), run(|context| Operation::BaseGet { scale: scale(context) })));
    let modifier = ArgumentBuilder::literal("modifier")
        .then(ArgumentBuilder::literal("add").then(id().then(amount)))
        .then(
            ArgumentBuilder::literal("remove")
                .then(id().executes(run(|context| Operation::ModifierRemove { id: string(context, "id") }))),
        )
        .then(ArgumentBuilder::literal("value").then(ArgumentBuilder::literal("get").then(scaled(
            id(),
            run(|context| Operation::ModifierGet { id: string(context, "id"), scale: scale(context) }),
        ))));
    let attribute = ResourceArgument {
        registry: "minecraft:attribute",
        keys: BUILTIN_ATTRIBUTE_SPECS.iter().map(|spec| spec.name).collect(),
    };
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(
        ArgumentBuilder::literal("attribute")
            .requires(Rc::new(|source: &Source| source.permission >= 2))
            .then(
                ArgumentBuilder::argument("target", Rc::new(EntityArgument { single: true, names: names.to_vec() }))
                    .then(
                        ArgumentBuilder::argument("attribute", Rc::new(attribute))
                            .then(get)
                            .then(base)
                            .then(modifier),
                    ),
            ),
    );
    dispatcher
}

#[derive(Debug)]
pub enum AttributeError {
    Syntax(CommandSyntaxException),
    /// A selector or a UUID, which has no target resolver yet.
    UnsupportedTarget,
}
pub fn parse(input: &str, permission: u8) -> Result<Action, AttributeError> {
    let source = source(permission);
    dispatcher(&[]).execute_str(input, &source).map_err(AttributeError::Syntax)?;
    let action = source.action.borrow_mut().take().expect("executed attribute");
    if is_selector_or_uuid(&action.target) {
        return Err(AttributeError::UnsupportedTarget);
    }
    Ok(action)
}
pub fn suggestions(input: &str, permission: u8, names: &[String]) -> Result<Suggestions, SuggestionError> {
    let dispatcher = dispatcher(names);
    dispatcher.completion_suggestions_at_end(&dispatcher.parse(input, &source(permission)))
}

/// The command result of the three `get` forms, `(int)(value * scale)`. The
/// result of a change is 1.
pub fn scaled_result(value: f64, scale: f64) -> i32 {
    // Java's narrowing saturates and maps NaN to 0, as `as` does.
    (value * scale) as i32
}

/// `Component.translatable(attribute.getDescriptionId())`.
fn attribute_name(key: &str) -> Arg {
    let path = key.split_once(':').map_or(key, |(_, path)| path);
    Arg::Component(translatable(&format!("attribute.name.{path}"), vec![]))
}
fn text(value: &str) -> Arg {
    Arg::Primitive(Primitive::Str(value.into()))
}

// `target` is `Entity.getName` below: for a player the plain profile name,
// without the team decoration that `/effect` shows.
pub fn value_success(key: &str, target: &str, value: f64) -> Component {
    number_feedback("commands.attribute.value.get.success", key, target, value)
}
pub fn base_value_success(key: &str, target: &str, value: f64) -> Component {
    number_feedback("commands.attribute.base_value.get.success", key, target, value)
}
/// `value` is the requested value, not the clamped one.
pub fn base_set_success(key: &str, target: &str, value: f64) -> Component {
    number_feedback("commands.attribute.base_value.set.success", key, target, value)
}
fn number_feedback(message: &str, key: &str, target: &str, value: f64) -> Component {
    translatable(message, vec![attribute_name(key), text(target), Arg::Primitive(Primitive::Double(value))])
}
pub fn modifier_value_success(id: &str, key: &str, target: &str, amount: f64) -> Component {
    translatable(
        "commands.attribute.modifier.value.get.success",
        vec![text(id), attribute_name(key), text(target), Arg::Primitive(Primitive::Double(amount))],
    )
}
pub fn modifier_add_success(id: &str, key: &str, target: &str) -> Component {
    translatable("commands.attribute.modifier.add.success", vec![text(id), attribute_name(key), text(target)])
}
pub fn modifier_remove_success(id: &str, key: &str, target: &str) -> Component {
    translatable("commands.attribute.modifier.remove.success", vec![text(id), attribute_name(key), text(target)])
}
/// The entity type has no such attribute; checked before the modifier.
pub fn no_attribute(key: &str, target: &str) -> Component {
    translatable("commands.attribute.failed.no_attribute", vec![text(target), attribute_name(key)])
}
pub fn no_modifier(id: &str, key: &str, target: &str) -> Component {
    translatable("commands.attribute.failed.no_modifier", vec![attribute_name(key), text(target), text(id)])
}
pub fn modifier_already_present(id: &str, key: &str, target: &str) -> Component {
    translatable(
        "commands.attribute.failed.modifier_already_present",
        vec![text(id), attribute_name(key), text(target)],
    )
}

/// Vanilla permission-2 packet of a tree that holds only `/attribute`.
#[cfg(test)]
pub(crate) const VANILLA_TREE: &str = "15000101010102096174747269627574650201030674617267657406010203040506096174747269627574652d136d696e6563726166743a617474726962757465050107036765740102080404626173650103090a0b086d6f6469666965720600057363616c65020001010c0373657401010d0361646401010e0672656d6f766501010f0576616c756506000576616c75650200020110026964230600026964230101110367657402031213140576616c75650200060107026964230500096164645f76616c75650500136164645f6d756c7469706c6965645f626173650500146164645f6d756c7469706c6965645f746f74616c00";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{
        effect_command::syntax_failure,
        tree_packet::{encode_commands_packet, usable_tree},
    };
    use serde_json::json;

    const ARMOR: &str = "minecraft:generic.armor";

    #[test]
    fn every_branch_gives_its_action() {
        let id = || "minecraft:foo".to_owned();
        let add = |operation| Operation::ModifierAdd { id: id(), amount: 0.1, operation };
        for (tail, operation) in [
            ("get", Operation::Get { scale: 1.0 }),
            ("get 1.5", Operation::Get { scale: 1.5 }),
            ("base get", Operation::BaseGet { scale: 1.0 }),
            ("base get -.5", Operation::BaseGet { scale: -0.5 }),
            ("base set 5000", Operation::BaseSet { value: 5000.0 }),
            ("modifier add foo 0.1 add_value", add(ModifierOperation::AddValue)),
            ("modifier add foo 0.1 add_multiplied_base", add(ModifierOperation::AddMultipliedBase)),
            ("modifier add foo 0.1 add_multiplied_total", add(ModifierOperation::AddMultipliedTotal)),
            ("modifier remove minecraft:foo", Operation::ModifierRemove { id: id() }),
            ("modifier value get foo", Operation::ModifierGet { id: id(), scale: 1.0 }),
            ("modifier value get :foo 2", Operation::ModifierGet { id: id(), scale: 2.0 }),
        ] {
            let expected = Action { target: "Bob".into(), attribute: 0, key: ARMOR, operation };
            assert_eq!(parse(&format!("attribute Bob generic.armor {tail}"), 2).unwrap(), expected, "{tail}");
        }
        // The IDs of the original registry.
        for (id, key) in [
            (2, "generic.attack_damage"),
            (5, "player.block_break_speed"),
            (18, "generic.max_health"),
            (21, "generic.movement_speed"),
            (26, "zombie.spawn_reinforcements"),
            (30, "generic.water_movement_efficiency"),
        ] {
            let action = parse(&format!("attribute Bob {key} get"), 2).unwrap();
            assert_eq!((action.attribute, action.key), (id, format!("minecraft:{key}").as_str()));
        }
        assert_eq!(BUILTIN_ATTRIBUTE_SPECS.len(), 31);
    }

    #[test]
    fn syntax_errors_have_the_original_component_and_cursor() {
        let plain = |key: &str| json!({ "translate": key });
        for (input, cursor, component) in [
            ("attribute", 9, plain("command.unknown.command")),
            ("attribute Bob", 13, plain("command.unknown.command")),
            ("attribute Bob generic.armor", 27, plain("command.unknown.command")),
            ("attribute Bob generic.armor base", 32, plain("command.unknown.command")),
            ("attribute Bob generic.armor base set", 36, plain("command.unknown.command")),
            ("attribute Bob generic.armor base set x", 37, plain("parsing.double.expected")),
            ("attribute Bob generic.armor base set 1 2", 39, plain("command.unknown.argument")),
            ("attribute Bob generic.max_health base set 1e3", 43, plain("command.expected.separator")),
            ("attribute Bob generic.armor modifier add foo 1", 46, plain("command.unknown.command")),
            ("attribute Bob generic.armor modifier add foo 1 add", 47, plain("command.unknown.argument")),
            ("attribute Bob generic.armor modifier add a:b:c 1 add_value", 41, plain("argument.id.invalid")),
            ("attribute Bob generic.armor modifier value get", 46, plain("command.unknown.command")),
            (
                "attribute Bob max_health get",
                24,
                json!({"translate":"argument.resource.not_found",
                    "with":["minecraft:max_health","minecraft:attribute"]}),
            ),
            ("attribute Abcdefghijklmnopq generic.armor get", 10, plain("argument.entity.invalid")),
        ] {
            let Err(AttributeError::Syntax(error)) = parse(input, 2) else { panic!("{input}") };
            assert_eq!((error.cursor(), syntax_failure(&error).to_json()), (cursor, component), "{input}");
        }
    }

    #[test]
    fn permission_and_unsupported_targets() {
        let Err(AttributeError::Syntax(error)) = parse("attribute Bob generic.armor get", 1) else { panic!() };
        assert_eq!(error.raw_message().key, "command.unknown.command");
        for target in ["@e", "@s", "00000000-0000-0000-0000-000000000000"] {
            let input = format!("attribute {target} generic.armor get");
            assert!(matches!(parse(&input, 2), Err(AttributeError::UnsupportedTarget)));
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
        let mut all = BUILTIN_ATTRIBUTE_SPECS.iter().map(|spec| spec.name).collect::<Vec<_>>();
        all.sort_unstable();
        let generic = all.iter().copied().filter(|key| key.starts_with("minecraft:generic.")).collect::<Vec<_>>();
        let player = all.iter().copied().filter(|key| key.starts_with("minecraft:player.")).collect::<Vec<_>>();
        for (input, start, end, texts) in [
            ("attribute B", 10, 11, &["Bob"][..]),
            ("attribute Bob ", 14, 14, &all),
            ("attribute Bob gen", 14, 17, &generic),
            ("attribute Bob player.", 14, 21, &player),
            ("attribute Bob arm", 14, 17, &[ARMOR, "minecraft:generic.armor_toughness"]),
            (
                "attribute Bob minecraft:generic.max",
                14,
                35,
                &["minecraft:generic.max_absorption", "minecraft:generic.max_health"],
            ),
            ("attribute Bob generic.armor ", 28, 28, &["base", "get", "modifier"]),
            ("attribute Bob generic.armor base ", 33, 33, &["get", "set"]),
            ("attribute Bob generic.armor modifier ", 37, 37, &["add", "remove", "value"]),
            ("attribute Bob generic.armor modifier add ", 0, 0, &[]),
            (
                "attribute Bob generic.armor modifier add foo 1 ",
                47,
                47,
                &["add_multiplied_base", "add_multiplied_total", "add_value"],
            ),
            ("attribute Bob generic.armor modifier value ", 43, 43, &["get"]),
        ] {
            let texts = texts.iter().map(|text| text.to_string()).collect::<Vec<_>>();
            assert_eq!(suggest(input, 2), (start, end, texts), "{input}");
        }
        assert!(suggest("attribute Bob ", 1).2.is_empty());
    }

    #[test]
    fn feedback_equals_the_original() {
        let armor = json!({"translate":"attribute.name.generic.armor"});
        let speed = "minecraft:generic.movement_speed";
        for (component, text) in [
            (
                value_success(speed, "Bob", f64::from(0.1_f32)),
                r#"{"translate":"commands.attribute.value.get.success","with":[{"translate":"attribute.name.generic.movement_speed"},"Bob",0.10000000149011612]}"#,
            ),
            (
                base_value_success("minecraft:generic.max_health", "Bob", 5000.0),
                r#"{"translate":"commands.attribute.base_value.get.success","with":[{"translate":"attribute.name.generic.max_health"},"Bob",5000.0]}"#,
            ),
            (
                base_set_success("minecraft:generic.max_health", "Bob", 40.5),
                r#"{"translate":"commands.attribute.base_value.set.success","with":[{"translate":"attribute.name.generic.max_health"},"Bob",40.5]}"#,
            ),
            (
                modifier_value_success("my:bar", ARMOR, "Bob", 12345678.9),
                r#"{"translate":"commands.attribute.modifier.value.get.success","with":["my:bar",{"translate":"attribute.name.generic.armor"},"Bob",1.23456789E7]}"#,
            ),
        ] {
            assert_eq!(component.to_json_string(), text);
        }
        for (component, key, with) in [
            (modifier_add_success("my:bar", ARMOR, "Bob"), "modifier.add.success", json!(["my:bar", armor, "Bob"])),
            (modifier_remove_success("my:bar", ARMOR, "Bob"), "modifier.remove.success", json!(["my:bar", armor, "Bob"])),
            (no_attribute(ARMOR, "Bob"), "failed.no_attribute", json!(["Bob", armor])),
            (no_modifier("my:bar", ARMOR, "Bob"), "failed.no_modifier", json!([armor, "Bob", "my:bar"])),
            (
                modifier_already_present("my:bar", ARMOR, "Bob"),
                "failed.modifier_already_present",
                json!(["my:bar", armor, "Bob"]),
            ),
        ] {
            let key = format!("commands.attribute.{key}");
            assert_eq!(component.to_json(), json!({"translate":key,"with":with}));
        }
    }

    #[test]
    fn feedback_bytes_equal_the_original() {
        let hex = |component: Component| {
            component.to_network_nbt().unwrap().iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        };
        // ClientboundSystemChatPacket payloads without the trailing overlay byte.
        assert_eq!(
            hex(value_success("minecraft:generic.max_health", "Bob", 20.0)),
            "0a090004776974680a000000030800097472616e736c61746500216174747269627574652e6e616d652e67656e657269632e6d61785f6865616c7468000800000003426f62000600004034000000000000000800097472616e736c6174650024636f6d6d616e64732e6174747269627574652e76616c75652e6765742e7375636365737300"
        );
        assert_eq!(hex(modifier_value_success("my:bar", ARMOR, "Bob", 12345678.9)), "0a090004776974680a0000000408000000066d793a626172000800097472616e736c617465001c6174747269627574652e6e616d652e67656e657269632e61726d6f72000800000003426f620006000041678c29dccccccd000800097472616e736c617465002d636f6d6d616e64732e6174747269627574652e6d6f6469666965722e76616c75652e6765742e7375636365737300");
    }

    #[test]
    fn results_are_narrowed_like_java() {
        for (value, scale, result) in [
            (20.0, 1.5, 30),
            (f64::from(0.1_f32), 1.0, 0),
            (f64::from(0.1_f32), 10000.0, 1000),
            (5000.0, -0.5, -2500),
            (12345678.9, 2.0, 24691357),
            (1024.0, 1e12, i32::MAX),
            (1024.0, -1e12, i32::MIN),
        ] {
            assert_eq!(scaled_result(value, scale), result);
        }
    }
}
