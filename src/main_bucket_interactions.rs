//! Native BucketItem endpoint. World, menu and statistic changes are
//! prepared before the shared menu transaction publishes any packets.
use super::main_world_interactions::MainInteractionResult;
use super::*;
use mc121_rust::{
    blocks::breaking::tool::can_place_on_in_adventure,
    bucket_interactions::{self, BucketAction, BucketKind, BucketResult, BucketWorld},
    fluid_physics::{FluidShapeCache, FluidState},
    geometry::VoxelShape,
    placement::{BlockPosition, PlacementWorld},
    world_interactions::{
        InteractionEvent, InteractionPlan, InteractionWorld, RuntimeInteractionWorld,
    },
};

struct BucketQuery<'a, 'b, F> {
    placement: RuntimeInteractionWorld<'a, F>,
    fluid_shapes: &'b mut FluidShapeCache,
    ultrawarm: bool,
    /// The used stack of a player without mayBuild, for its can_place_on.
    restricted: Option<&'b ItemStack>,
    /// `Level.mayInteract` for the using player.
    server: &'b Server,
    uuid: [u8; 16],
    border: CollisionBorder,
}
impl<F: FnMut(u32, BlockPosition) -> Result<bool>> PlacementWorld for BucketQuery<'_, '_, F> {
    fn block(&mut self, p: BlockPosition) -> Result<u32> {
        self.placement.block(p)
    }
    fn min_build_height(&mut self) -> Result<i32> {
        self.placement.min_build_height()
    }
    fn max_build_height(&mut self) -> Result<i32> {
        self.placement.max_build_height()
    }
    fn has_neighbor_signal(&mut self, p: BlockPosition) -> Result<bool> {
        self.placement.has_neighbor_signal(p)
    }
    fn inside_world_border(&mut self, p: BlockPosition) -> Result<bool> {
        self.placement.inside_world_border(p)
    }
    fn raw_brightness(&mut self, p: BlockPosition, n: i32) -> Result<i32> {
        self.placement.raw_brightness(p, n)
    }
    fn can_see_sky(&mut self, p: BlockPosition) -> Result<bool> {
        self.placement.can_see_sky(p)
    }
}
impl<F: FnMut(u32, BlockPosition) -> Result<bool>> InteractionWorld for BucketQuery<'_, '_, F> {
    fn unobstructed(&mut self, state: u32, p: BlockPosition) -> Result<bool> {
        self.placement.unobstructed(state, p)
    }
}
impl<F: FnMut(u32, BlockPosition) -> Result<bool>> BucketWorld for BucketQuery<'_, '_, F> {
    fn may_interact(&mut self, position: BlockPosition) -> Result<bool> {
        self.server.may_interact(self.uuid, position, self.border)
    }
    fn may_use_item_at(
        &mut self,
        position: BlockPosition,
        face: geometry::Direction,
    ) -> Result<bool> {
        let Some(stack) = self.restricted else { return Ok(true) };
        // Player.mayUseItemAt steps back to the block that was hit.
        let (x, y, z) = face.step();
        let hit = (position.0.wrapping_sub(x), position.1.wrapping_sub(y), position.2.wrapping_sub(z));
        can_place_on_in_adventure(stack, self.placement.block(hit)?)
    }
    fn ultrawarm(&mut self) -> Result<bool> {
        Ok(self.ultrawarm)
    }
    fn fluid_shape(&mut self, p: BlockPosition, state: FluidState) -> Result<VoxelShape> {
        self.placement.fluid_shape(self.fluid_shapes, p, state)
    }
}

fn stage_fixture_bucket(
    world: &WorldBackend,
    plan: &InteractionPlan,
) -> Result<Option<(FlatWorld, Vec<BlockChange>)>> {
    let WorldBackend::Fixture(current) = world else {
        return Ok(None);
    };
    for (at, expected) in &plan.read_set {
        ensure!(
            current.block(at.0, at.1, at.2) == *expected,
            "world changed during bucket planning"
        );
    }
    let mut staged = current.clone();
    let mut changes = Vec::new();
    for event in &plan.events {
        if let InteractionEvent::Write {
            position,
            old_state,
            state,
            ..
        } = event
        {
            ensure!(
                staged.block(position.0, position.1, position.2) == *old_state,
                "staged bucket state changed"
            );
            placement::placement_block_name(*state)?;
            if staged.set_block(position.0, position.1, position.2, *state) {
                changes.push(BlockChange {
                    x: position.0,
                    y: position.1,
                    z: position.2,
                    state: *state,
                });
            }
        }
    }
    Ok(Some((staged, changes)))
}

/// ItemUtils.createFilledResult on the used hand. The outcome carries what
/// Player.drop would throw when a stacked bucket's result fits nowhere.
fn apply_bucket_result(
    menu: &mut PlayerContainer,
    hand: i32,
    action: BucketAction,
    output: &ItemStack,
    infinite_materials: bool,
) -> Result<ClickOutcome> {
    let mut outcome = ClickOutcome::default();
    if infinite_materials {
        if action == BucketAction::Pickup {
            let mut contains = false;
            for slot in &menu.inventory.slots()[5..46] {
                if !slot.is_empty() && slot.same_item_same_components(output)? {
                    contains = true;
                    break;
                }
            }
            if !contains {
                // Creative Inventory.add deliberately discards overflow;
                // ItemUtils does not create an overflow entity here.
                menu.add_pickup_to_inventory(&mut output.clone(), true)?;
            }
        }
        outcome.packets = menu.broadcast_changes()?;
    } else {
        let overflow = menu.use_up_hand_item(hand, 1, output.clone())?;
        if !overflow.is_empty() {
            outcome.drops.push(mc121_rust::container::DroppedStack {
                stack: overflow,
                around: false,
                trace_item: false,
            });
        }
        // ServerPlayerGameMode.useItem sends the whole inventory after a use
        // which changed the held stack.
        outcome.packets = vec![menu.full_sync()];
    }
    Ok(outcome)
}

impl Server {
    /// A refusal answers with the whole inventory, because the client has
    /// already filled or emptied the bucket in its own prediction.
    pub(super) async fn use_bucket_item(
        &self,
        id: i32,
        hand: i32,
    ) -> Result<MainInteractionResult> {
        let mut committed = false;
        let result = match self.try_use_bucket_item(id, hand, &mut committed).await {
            Err(error) if !committed => {
                eprintln!("{}", json!({"event":"bucket_interaction_refused","entity_id":id,"reason":format!("{error:#}")}));
                MainInteractionResult::Unsupported
            }
            result => result?,
        };
        if matches!(result, MainInteractionResult::Rejected | MainInteractionResult::Unsupported) {
            let players = self
                .players
                .read()
                .map_err(|_| anyhow!("player registry lock poisoned"))?;
            if let Some(container) = players.containers.get(&id) {
                container.transact(|menu| Ok(((), vec![menu.full_sync()])))?;
            }
        }
        Ok(result)
    }

    async fn try_use_bucket_item(
        &self,
        id: i32,
        hand: i32,
        committed: &mut bool,
    ) -> Result<MainInteractionResult> {
        let _operation = self.chat_dispatch.lock().await;
        let now = self
            .clock
            .read()
            .map_err(|_| anyhow!("world clock lock poisoned"))?
            .game_time;
        let bounds = self
            .border
            .read()
            .map_err(|_| anyhow!("world border lock poisoned"))?
            .bounds(self.epoch.elapsed().as_millis() as i64);
        let border = CollisionBorder {
            min_x: bounds.min_x,
            min_z: bounds.min_z,
            max_x: bounds.max_x,
            max_z: bounds.max_z,
        };
        let mut world = self.world.write().await;
        let mut players = self
            .players
            .write()
            .map_err(|_| anyhow!("player registry lock poisoned"))?;
        let result = self.use_bucket_item_locked(&mut world, &mut players, id, hand, now, border, committed);
        self.drain_level_effects(&mut world, &mut players, now, border);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn use_bucket_item_locked(
        &self,
        mut world: &mut WorldBackend,
        players: &mut LivePlayers,
        id: i32,
        hand: i32,
        now: i64,
        border: CollisionBorder,
        committed: &mut bool,
    ) -> Result<MainInteractionResult> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Ok(MainInteractionResult::Rejected);
        }
        let Some(player) = players.registry.get(id).cloned() else {
            return Ok(MainInteractionResult::Rejected);
        };
        let container = players
            .containers
            .get(&id)
            .context("bucket player inventory missing")?
            .clone();
        let selected = container.read(|menu| menu.inventory.selected_stack(hand).cloned())??;
        let Some(kind) = BucketKind::from_item_id(selected.item_id) else {
            return Ok(MainInteractionResult::Pass);
        };
        if selected.is_empty() {
            return Ok(MainInteractionResult::Pass);
        }
        if player.gamemode == 3 {
            return Ok(MainInteractionResult::Pass);
        }
        // This server's explicit fresh native policy owns permission state.
        // Imported source permissions do not inherit that policy merely
        // because their data could be read.
        if !matches!(&*world, WorldBackend::Fixture(_))
            || players.gameplay.require_supported_floor().is_err()
        {
            return Ok(MainInteractionResult::Unsupported);
        }
        let dimensions = player_physics::player_dimensions(player.metadata.pose, 1.)?;
        let eyes = geometry::player_eye_position(
            Vec3::new(player.position.x, player.position.y, player.position.z),
            dimensions.eye_height,
        );
        let end = bucket_interactions::pov_ray_end(
            eyes,
            player.position.pitch,
            player.position.yaw,
            player.block_interaction_range,
        )?;
        let ultrawarm = players.world_context.dimension.ultrawarm;
        let mut query = BucketQuery {
            placement: RuntimeInteractionWorld::new(
                &mut world,
                world::MIN_Y,
                world::MAX_Y + 1,
                border,
                |_, _| bail!("BucketItem does not run entity placement obstruction"),
            )?,
            fluid_shapes: &mut players.world_interactions.fluid_shapes,
            ultrawarm,
            restricted: (player.gamemode == 2).then_some(&selected),
            server: self,
            uuid: player.profile.uuid,
            border,
        };
        let bucket = match bucket_interactions::plan_bucket_use(kind, eyes, end, &mut query)? {
            BucketResult::Plan(plan) => plan,
            BucketResult::Pass => return Ok(MainInteractionResult::Pass),
            BucketResult::Rejected => return Ok(MainInteractionResult::Rejected),
            BucketResult::Unsupported(_) => return Ok(MainInteractionResult::Unsupported),
        };
        drop(query);
        let plan = bucket.interaction;
        if plan.has_required_hooks()
            || plan.events.iter().any(|event| {
                matches!(
                    event,
                    InteractionEvent::CreateBlockEntity(_)
                        | InteractionEvent::DropResources { .. }
                        | InteractionEvent::BucketEvaporation { .. }
                )
            })
        {
            return Ok(MainInteractionResult::Unsupported);
        }
        let output = ItemStack::new(bucket.resulting_bucket.item_id(), 1)?;
        let action = bucket.action;
        let infinite = player.gamemode == 1;
        let overflows = !container
            .read(|menu| apply_bucket_result(&mut menu.clone(), hand, action, &output, infinite))??
            .drops
            .is_empty();
        let position = player.position;
        let eye_height = dimensions.eye_height;
        let drop = if overflows {
            players.certify_player_drop(
                &mut world,
                player.profile.uuid,
                position,
                player.metadata.pose,
                now,
                border,
                &self.entity_events,
            )?
        } else {
            PlayerDrop { player_uuid: player.profile.uuid, position, eye_height, around: false, trace_item: false }
        };
        players.random_block_ticks.prepare_plan(&mut world, &plan)?;
        let source_edit = match players.prepare_required_native_source_edit(&world, &plan) {
            Ok(token) => Some(token),
            Err(error) => {
                eprintln!("{}", json!({"event":"bucket_interaction_unsupported","entity_id":id,"reason":format!("{error:#}")}));
                return Ok(MainInteractionResult::Unsupported);
            }
        };
        players.world_interactions.can_append(plan.events.len())?;
        let Some((staged_world, changes)) = stage_fixture_bucket(&world, &plan)? else {
            return Ok(MainInteractionResult::Unsupported);
        };
        let mut stats = players
            .gameplay
            .snapshot_player_stats(player.profile.uuid)?;
        let stat = mc121_rust::player_stats::stat_key("minecraft:used", kind.registry_name())
            .context("bucket use statistic missing")?;
        stats.increment(stat, 1)?;
        let uuid = player.profile.uuid;
        let counter_plan = plan.clone();
        let LivePlayers {
            gameplay,
            world_interactions,
            chunk_runtime,
            entity_source,
            random_block_ticks,
            item_runtime,
            player_random,
            ..
        } = &mut *players;
        let mut published = Ok(());
        menu_action_with_items(
            &container,
            DropCommitOwner {
                runtime: item_runtime,
                player_random: player_random
                    .get_mut(&id)
                    .context("retained player random missing")?,
                stats,
                entity_counter: &self.entities,
            },
            drop,
            |menu| {
                ensure!(
                    menu.inventory.selected_stack(hand)? == &selected,
                    "bucket hand changed during transaction"
                );
                apply_bucket_result(menu, hand, action, &output, infinite)
            },
            |_| {
                ensure!(overflows, "bucket overflow changed during transaction");
                Ok(())
            },
            || random_seed::create_random().map_err(anyhow::Error::from),
            DropCommitCallbacks {
                prepare: move |menu: &mut PlayerContainer, stats| {
                    let local = menu.take_local_slot_changes();
                    let prepared = gameplay.prepare_menu_block_commit(
                        uuid,
                        &menu.inventory,
                        local,
                        stats,
                        changes.clone(),
                    )?;
                    Ok((prepared, staged_world, changes, plan.events))
                },
                before_spawn: || {},
                commit: |(prepared, staged_world, changes, events): (
                    main_item_gameplay::PreparedGameplayMenu<'_>, _, Vec<BlockChange>, Vec<InteractionEvent>,
                )| {
                    *committed = true;
                    *world = WorldBackend::Fixture(staged_world);
                    let counter_result = random_block_ticks.observe_plan(&counter_plan);
                    let lighting = (|| -> Result<Vec<WorldUpdate>> {
                        for change in &changes {
                            chunk_runtime.invalidate_block_lighting((change.x, change.y, change.z))?;
                        }
                        chunk_runtime.settle_lighting(&world)
                    })();
                    let source_result = if let Some(source) = entity_source {
                        if counter_result.is_err() {
                            source.invalidate(
                                "bucket random tick counter update failed after world commit",
                            );
                            Ok(())
                        } else {
                            match source_edit {
                                Some(token) => source.observe_owned_commit(token, &world),
                                None if !changes.is_empty() => {
                                    source.invalidate(
                                        "bucket mutation has no complete native transaction",
                                    );
                                    Ok(())
                                }
                                None => Ok(()),
                            }
                        }
                    } else {
                        Ok(())
                    };
                    prepared.commit();
                    world_interactions.append_from_player(id, position, events);
                    let mut updates = changes
                        .into_iter()
                        .map(WorldUpdate::Block)
                        .collect::<Vec<_>>();
                    published = match counter_result.and(source_result).and(lighting) {
                        Ok(light) => {
                            updates.extend(light);
                            self.publish_blocks(updates);
                            Ok(())
                        }
                        Err(error) => {
                            // World/menu/stat data already form a complete commit.
                            // The real lighting owner retains its failed work; keep
                            // ordered block publication and report the light error.
                            self.publish_blocks(updates);
                            Err(error)
                        }
                    };
                },
            },
        )?;
        published?;
        Ok(MainInteractionResult::Applied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket(kind: BucketKind, count: i32) -> ItemStack {
        ItemStack::new(kind.item_id(), count).unwrap()
    }
    fn apply(held: ItemStack, output: BucketKind, full: bool, creative: bool) -> (PlayerContainer, ClickOutcome) {
        let mut menu = PlayerContainer::new();
        if full {
            for slot in 9..45 {
                menu.inventory.set_creative_slot(slot, ItemStack::new(1, 64).unwrap()).unwrap();
            }
        }
        let action = if held.item_id == BucketKind::Empty.item_id() { BucketAction::Pickup } else { BucketAction::Empty };
        menu.set_hand_stack(0, held).unwrap();
        let outcome = apply_bucket_result(&mut menu, 0, action, &bucket(output, 1), creative).unwrap();
        (menu, outcome)
    }
    fn water_count(menu: &PlayerContainer) -> i32 {
        menu.inventory.slots().iter().filter(|s| s.item_id == BucketKind::Water.item_id()).map(|s| s.count).sum()
    }

    #[test]
    fn a_single_bucket_is_replaced_in_the_hand() {
        for (held, output) in [(BucketKind::Empty, BucketKind::Water), (BucketKind::Water, BucketKind::Empty), (BucketKind::Lava, BucketKind::Empty)] {
            let (menu, outcome) = apply(bucket(held, 1), output, true, false);
            assert_eq!(menu.inventory.selected_stack(0).unwrap(), &bucket(output, 1));
            assert!(outcome.drops.is_empty());
            assert_eq!(outcome.packets.iter().map(|p| p.id).collect::<Vec<_>>(), [0x13]);
        }
    }
    #[test]
    fn a_stack_of_sixteen_loses_one_and_stores_or_drops_the_filled_bucket() {
        let (menu, outcome) = apply(bucket(BucketKind::Empty, 16), BucketKind::Water, false, false);
        assert_eq!(menu.inventory.selected_stack(0).unwrap(), &bucket(BucketKind::Empty, 15));
        assert_eq!((water_count(&menu), outcome.drops.len()), (1, 0));
        let (menu, outcome) = apply(bucket(BucketKind::Empty, 16), BucketKind::Water, true, false);
        assert_eq!(menu.inventory.selected_stack(0).unwrap(), &bucket(BucketKind::Empty, 15));
        assert_eq!((water_count(&menu), outcome.drops.len()), (0, 1));
        let drop = &outcome.drops[0];
        assert_eq!((&drop.stack, drop.around, drop.trace_item), (&bucket(BucketKind::Water, 1), false, false));
    }
    #[test]
    fn creative_keeps_the_held_bucket_and_owns_one_filled_copy() {
        let (menu, outcome) = apply(bucket(BucketKind::Empty, 16), BucketKind::Water, false, true);
        assert_eq!(menu.inventory.selected_stack(0).unwrap(), &bucket(BucketKind::Empty, 16));
        assert_eq!((water_count(&menu), outcome.drops.len()), (1, 0));
        let (menu, _) = apply(bucket(BucketKind::Water, 1), BucketKind::Empty, false, true);
        assert_eq!(menu.inventory.selected_stack(0).unwrap(), &bucket(BucketKind::Water, 1));
    }
}
