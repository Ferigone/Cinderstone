//! Retained difficulty updates for the supported single-level server.
use super::*;
use main_administration::{AdminEffect, CommandOutcome};
use mc121_rust::admission_commands::{CommandError, CommandMessage, MessageArg};

pub(super) fn id(value: mc121_rust::survival::Difficulty) -> i32 {
    use mc121_rust::survival::Difficulty::*;
    match value { Peaceful => 0, Easy => 1, Normal => 2, Hard => 3 }
}
/// The `difficulty` property: `Difficulty.byId` wraps a number, an unknown name is easy.
pub(super) fn from_property(value: Option<&str>) -> i32 {
    let Some(text) = value else { return 1 };
    match text.parse::<i32>() {
        Ok(number) => number.rem_euclid(4),
        Err(_) => mc121_rust::commands::difficulty_command::NAMES.iter().position(|name| *name == text).unwrap_or(1) as i32,
    }
}
/// `DedicatedServerProperties.hardcore` turns the death screen into spectator mode,
/// which has no owner yet. An imported world keeps its own flag for the client.
pub(super) fn require_supported_hardcore(property: Option<&str>, imported: bool) -> Result<()> {
    if property.is_some_and(|text| text.eq_ignore_ascii_case("true")) {
        ensure!(imported, "hardcore=true is not supported: a dead player cannot become a spectator yet");
        eprintln!("{}", json!({"event":"hardcore_death_unsupported","reason":"dead players respawn instead of becoming spectators"}));
    }
    Ok(())
}
impl LivePlayers {
    fn difficulty_packet(&self) -> Packet {
        Packet { id: 0x0b, payload: encoded(|w| {w.u8(id(self.native_difficulty) as u8).bool(self.difficulty_locked);}) }
    }
    fn publish_difficulty(&self, events: &broadcast::Sender<PlayerEvent>) {
        let _ = events.send(PlayerEvent::WorldAudience {
            recipients: Arc::new(self.registry.snapshot().iter().map(|p|p.entity_id).collect()),
            packets: Arc::new(vec![self.difficulty_packet()]),
        });
    }
    /// `MinecraftServer.setDifficulty`.
    pub(super) fn set_difficulty(&mut self, requested: i32, force: bool, hardcore: bool, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        if !force && self.difficulty_locked { return Ok(()); }
        let difficulty = if hardcore { 3 } else { requested };
        self.fire_runtime.set_difficulty(difficulty)?;
        self.native_difficulty = mc121_rust::survival::Difficulty::from_id(difficulty);
        self.publish_difficulty(events);
        Ok(())
    }
    /// `MinecraftServer.setDifficultyLocked`.
    pub(super) fn set_difficulty_locked(&mut self, locked: bool, events: &broadcast::Sender<PlayerEvent>) {
        self.difficulty_locked = locked;
        self.publish_difficulty(events);
    }
}
impl Server {
    pub(super) fn current_difficulty_packet(&self) -> Result<Packet> {
        Ok(self.players.read().map_err(|_|anyhow!("players poisoned"))?.difficulty_packet())
    }
    /// The client's difficulty (0x02) and difficulty lock (0x19) packets.
    /// Without permission level 2 they are ignored without an answer.
    pub(super) fn change_difficulty_options(&self, player: i32, difficulty: Option<u8>, locked: Option<bool>) -> Result<()> {
        let mut players = self.players.write().map_err(|_|anyhow!("players poisoned"))?;
        let uuid = players.registry.get(player).context("difficulty packet source absent")?.profile.uuid;
        if self.administration.read().map_err(|_|anyhow!("administration poisoned"))?.permission_level(uuid) < 2 { return Ok(()); }
        if let Some(difficulty) = difficulty {
            players.set_difficulty(i32::from(difficulty % 4), false, self.hardcore, &self.entity_events)?;
        }
        if let Some(locked) = locked { players.set_difficulty_locked(locked, &self.entity_events); }
        Ok(())
    }
    pub(super) fn execute_difficulty_command(&self, line: &str, permission: u8) -> Result<CommandOutcome> {
        let mut players = self.players.write().map_err(|_|anyhow!("players poisoned"))?;
        let result = mc121_rust::commands::difficulty_command::execute(line,permission,id(players.native_difficulty),self.hardcore);
        match result {
            Ok(response) => {
                if response.changed {
                    players.set_difficulty(response.effective, true, self.hardcore, &self.entity_events)?;
                }
                let name = mc121_rust::commands::difficulty_command::NAMES[response.display_id as usize];
                let key = match name { "peaceful"=>"options.difficulty.peaceful", "easy"=>"options.difficulty.easy", "normal"=>"options.difficulty.normal", _=>"options.difficulty.hard" };
                Ok(CommandOutcome { result: Ok(response.result), effects: vec![AdminEffect::Feedback {
                    message: CommandMessage::new(response.key,vec![MessageArg::Component(Box::new(CommandMessage::new(key,vec![])))]),
                    broadcast_to_ops: response.changed,
                }] })
            }
            Err(error) => {
                let error = if error.raw_message().key == "commands.difficulty.failure" {
                    CommandError::Message(CommandMessage::new("commands.difficulty.failure",vec![MessageArg::Text(error.raw_message().args[0].java_to_string())]))
                } else { CommandError::Host(error.message()) };
                Ok(CommandOutcome { result: Err(error), effects: vec![] })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn players() -> (LivePlayers, broadcast::Receiver<PlayerEvent>, broadcast::Sender<PlayerEvent>) {
        let (events, receiver) = broadcast::channel(16);
        let dimension = DimensionFacts { min_y: -64, height: 384, logical_height: 384, ultrawarm: false, has_skylight: true, has_ceiling: false };
        let context = WorldContext::new(dimension, WorldRules::default(), WeatherState::default());
        let random = LegacyRandomSource::new(1);
        (LivePlayers::new(random.clone(), random, context, 2, true, events.clone()), receiver, events)
    }
    fn sent(events: &mut broadcast::Receiver<PlayerEvent>) -> Option<Vec<u8>> {
        match events.try_recv().ok()? {
            PlayerEvent::WorldAudience { packets, .. } => { assert_eq!(packets[0].id, 0x0b); Some(packets[0].payload.clone()) }
            _ => panic!("unexpected event"),
        }
    }

    #[test]
    fn property_values_follow_java() {
        for (text, expected) in [("peaceful", 0), ("hard", 3), ("Hard", 1), ("hard ", 1), ("nightmare", 1), ("", 1),
            ("2", 2), ("4", 0), ("-1", 3), ("99999999999", 1)] {
            assert_eq!(from_property(Some(text)), expected, "{text:?}");
        }
        assert_eq!(from_property(None), 1);
    }
    #[test]
    fn a_hardcore_property_needs_spectators() {
        assert!(require_supported_hardcore(Some("TRUE"), false).is_err());
        for (text, imported) in [(Some("false"), false), (Some("yes"), false), (None, false), (Some("true"), true)] {
            require_supported_hardcore(text, imported).unwrap();
        }
    }
    #[tokio::test]
    async fn only_operators_change_the_difficulty_options() {
        use crate::persistence_smoke::{join, scratch, test_server};
        let folder = scratch("difficulty-options");
        let server = test_server(&folder).await;
        join(&server, 1, "Operator");
        join(&server, 2, "Guest");
        server.execute_administration("op Operator", None).await.unwrap();
        let mut events = server.entity_events.subscribe();
        let mut change = |player, difficulty, locked| {
            server.change_difficulty_options(player, difficulty, locked).unwrap();
            crate::persistence_smoke::received(&mut events).into_iter()
                .map(|(to, packets)| (to, packets[0].payload.clone())).collect::<Vec<_>>()
        };
        assert_eq!(change(2, Some(3), None), []);
        assert_eq!(change(2, None, Some(true)), []);
        // Difficulty.byId wraps every unsigned byte.
        assert_eq!(change(1, Some(255), None), [(vec![1, 2], vec![3, 0])]);
        assert_eq!(change(1, None, Some(true)), [(vec![1, 2], vec![3, 1])]);
        assert_eq!(change(1, Some(0), None), []);
        // The lock survives a save of the native world.
        for id in [1, 2] { server.players.write().unwrap().registry.remove(id); }
        server.save().await.unwrap();
        let saved: SavedWorld = serde_json::from_slice(&std::fs::read(folder.join("world.json")).unwrap()).unwrap();
        assert!(saved.difficulty_locked);
        std::fs::remove_dir_all(folder).unwrap();
    }
    #[test]
    fn a_locked_difficulty_changes_only_by_force() {
        let (mut players, mut received, events) = players();
        players.set_difficulty(2, false, false, &events).unwrap();
        assert_eq!(sent(&mut received), Some(vec![2, 0]));
        // An unchanged value is repeated to everyone.
        players.set_difficulty(2, false, false, &events).unwrap();
        assert_eq!(sent(&mut received), Some(vec![2, 0]));
        players.set_difficulty_locked(true, &events);
        assert_eq!(sent(&mut received), Some(vec![2, 1]));
        players.set_difficulty(0, false, false, &events).unwrap();
        assert_eq!((sent(&mut received), id(players.native_difficulty)), (None, 2));
        players.set_difficulty(0, true, false, &events).unwrap();
        assert_eq!(sent(&mut received), Some(vec![0, 1]));
        players.set_difficulty_locked(false, &events);
        assert_eq!(sent(&mut received), Some(vec![0, 0]));
        // Hardcore world data is always hard.
        players.set_difficulty(1, false, true, &events).unwrap();
        assert_eq!((sent(&mut received), id(players.native_difficulty)), (Some(vec![3, 0]), 3));
    }
}
