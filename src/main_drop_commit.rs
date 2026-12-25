//! Atomic application-side menu/drop commit over the proved core seam.
//! Caller owns the registry lock and its global unused entity-ID counter.
use super::*;
use crate::main_block_break::{commit_entities, StagedDrops};
use mc121_rust::{
    container::DroppedStack,
    item_entity::{spawn_player_drop_with_factory, PlayerDrop},
    player_stats::{DropStatEvent, PlayerStats},
    runtime_entities::{NativeEntityAddition, PreparedItemBatch, PreparedNativeEntityBatch},
};

pub(super) struct DropCommitOwner<'a> {
    pub runtime: &'a mut RuntimeEntities,
    pub player_random: &'a mut LegacyRandomSource,
    pub stats: PlayerStats,
    pub entity_counter: &'a AtomicI32,
}

pub(super) struct DropCommitCallbacks<F, B, C> {
    pub prepare: F,
    pub before_spawn: B,
    pub commit: C,
}

/// Experience that the operation awarded before it drops its items. The staged
/// orbs, their level random and entity IDs come first, then those of the items.
pub(super) struct DropCommitAwards<'a> {
    pub staged: StagedDrops,
    pub runtime: &'a mut main_experience::MainExperienceRuntime,
    pub events: &'a broadcast::Sender<PlayerEvent>,
    /// Runs between the last orb and the first item.
    pub awarded: Box<dyn FnOnce() + 'a>,
}
enum PreparedEntities<'a> {
    Items(PreparedItemBatch<'a>),
    Awarded {
        entities: PreparedNativeEntityBatch<'a>,
        orbs: usize,
        awards: Vec<std::ops::Range<usize>>,
        experience: main_experience::NativeMenuExperienceStage,
        runtime: &'a mut main_experience::MainExperienceRuntime,
        events: &'a broadcast::Sender<PlayerEvent>,
        awarded: Box<dyn FnOnce() + 'a>,
    },
}
impl PreparedEntities<'_> {
    fn commit(self, world_random: LegacyRandomSource) {
        match self {
            Self::Items(items) => { items.commit_with_world_random(world_random); }
            Self::Awarded { entities, orbs, awards, experience, runtime, events, awarded } => {
                let mut awarded = Some(awarded);
                commit_entities(entities, world_random, awards, experience, runtime, events, |ordinal| {
                    if ordinal == orbs {
                        if let Some(awarded) = awarded.take() { awarded(); }
                    }
                });
            }
        }
    }
}

pub(super) fn menu_action_with_items<J, F, B, C>(
    container: &SharedContainer,
    owner: DropCommitOwner<'_>,
    player: PlayerDrop,
    operation: impl FnOnce(&mut PlayerContainer) -> Result<ClickOutcome>,
    readiness: impl FnOnce(&[DroppedStack]) -> Result<()>,
    factory: impl FnMut() -> Result<LegacyRandomSource>,
    callbacks: DropCommitCallbacks<F, B, C>,
) -> Result<()>
where
    F: FnOnce(&mut PlayerContainer, PlayerStats) -> Result<J>,
    B: FnOnce(),
    C: FnOnce(J),
{
    menu_action_with_awards_and_items(container, owner, None, player, operation, readiness, factory, callbacks)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn menu_action_with_awards_and_items<J, F, B, C>(
    container: &SharedContainer,
    owner: DropCommitOwner<'_>,
    awards: Option<DropCommitAwards<'_>>,
    player: PlayerDrop,
    operation: impl FnOnce(&mut PlayerContainer) -> Result<ClickOutcome>,
    readiness: impl FnOnce(&[DroppedStack]) -> Result<()>,
    mut factory: impl FnMut() -> Result<LegacyRandomSource>,
    callbacks: DropCommitCallbacks<F, B, C>,
) -> Result<()>
where
    F: FnOnce(&mut PlayerContainer, PlayerStats) -> Result<J>,
    B: FnOnce(),
    C: FnOnce(J),
{
    let DropCommitCallbacks {
        prepare,
        before_spawn,
        commit,
    } = callbacks;
    let DropCommitOwner {
        runtime,
        player_random,
        stats,
        entity_counter,
    } = owner;
    let mut staged_player = player_random.clone();
    let (mut staged_world, first_id) = match &awards {
        Some(awards) => (awards.staged.level_random.clone(), awards.staged.next_id),
        None => (runtime.world_random_mut().clone(), entity_counter.load(Ordering::Relaxed)),
    };
    let mut staged_stats = stats;
    container.transact_with_commit(
        move |menu| {
            let outcome = operation(menu)?;
            let count = outcome
                .drops
                .iter()
                .filter(|drop| !drop.stack.is_empty())
                .count();
            let next_id = first_id
                .checked_add(i32::try_from(count)?)
                .context("entity ID space exhausted")?;
            // Check every stack and all world/gameplay capabilities before any
            // actual item factory or world/player random draw is requested.
            for drop in &outcome.drops {
                drop.stack.encode_canonical()?;
            }
            if count != 0 {
                readiness(&outcome.drops)?;
            }
            for drop in &outcome.drops {
                if !drop.stack.is_empty() {
                    // Supported native world-add has no stack-mutating listener.
                    staged_stats.award_drop(DropStatEvent {
                        constructed: true,
                        trace_item: drop.trace_item,
                        returned_item_id: Some(drop.stack.item_id),
                        original_count: drop.stack.count,
                    })?;
                }
            }
            let extra = prepare(menu, staged_stats)?;
            let mut entries = Vec::with_capacity(count);
            let mut id = first_id;
            for drop in outcome.drops {
                let context = PlayerDrop {
                    around: drop.around,
                    trace_item: drop.trace_item,
                    ..player
                };
                if let Some((state, random)) = spawn_player_drop_with_factory(
                    id,
                    context,
                    drop.stack,
                    &mut staged_player,
                    &mut staged_world,
                    &mut factory,
                )? {
                    entries.push((state, random));
                    id += 1;
                }
            }
            ensure!(
                id == next_id,
                "drop construction count changed after validation"
            );
            let prepared = match awards {
                None => PreparedEntities::Items(runtime.prepare_items(entries)?),
                Some(DropCommitAwards { staged, runtime: experience_runtime, events, awarded }) => {
                    let StagedDrops { mut additions, awards, experience, .. } = staged;
                    let orbs = additions.len();
                    additions.extend(entries.into_iter()
                        .map(|(state, random)| NativeEntityAddition::Item(state, random)));
                    PreparedEntities::Awarded {
                        entities: runtime.prepare_native_entities(additions)?,
                        orbs, awards, experience, runtime: experience_runtime, events, awarded,
                    }
                }
            };
            Ok((
                (prepared, staged_player, staged_world, extra, next_id),
                outcome.packets,
            ))
        },
        |(prepared, next_player, next_world, extra, next_id)| {
            *player_random = next_player;
            entity_counter.store(next_id, Ordering::Relaxed);
            before_spawn();
            prepared.commit(next_world);
            // ServerPlayer.drop awards after world-add and before the menu's
            // shared publisher. Dirty stats do not emit a packet automatically.
            commit(extra);
        },
    )
}

impl LivePlayers {
    /// Prove every owner Player.drop(stack, false) needs before an item leaves
    /// the inventory, so that the later drop commit has nothing to refuse.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn certify_player_drop(
        &mut self,
        world: &mut WorldBackend,
        uuid: [u8; 16],
        position: Position,
        pose: u8,
        game_time: i64,
        border: CollisionBorder,
        events: &broadcast::Sender<PlayerEvent>,
    ) -> Result<PlayerDrop> {
        self.require_current_native_source(world)?;
        let facts = self.world_context.item_facts(game_time, border, false)?;
        ensure!(
            matches!(facts.rain, RainAvailability::NotRaining) || self.rain_context.is_some(),
            "item rain exposure provider unavailable"
        );
        ensure!(
            (f64::from(world::MIN_Y)..=f64::from(world::MAX_Y)).contains(&position.y),
            "drop is outside the build height"
        );
        let chunk = |value: f64| mc121_rust::entity_state::java_floor(value).div_euclid(16);
        self.chunk_runtime.certify_current_query_region(
            world,
            &mut self.chunk_transports,
            events,
            game_time,
            (chunk(position.x - 18.), chunk(position.z - 18.)),
            (chunk(position.x + 18.), chunk(position.z + 18.)),
        )?;
        Ok(PlayerDrop {
            player_uuid: uuid,
            position,
            eye_height: player_physics::player_dimensions(pose, 1.)?.eye_height,
            around: false,
            trace_item: false,
        })
    }
}

#[cfg(test)]
#[path = "../tools/main_drop_commit_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "../tools/main_survival_drops_tests.rs"]
mod survival_drops_tests;
