//! Real packet/body item-use composition for the native player.
//! Inventory edits are authoritative and await the ordinary menu broadcast.
use super::main_player_effects::{EffectHost, EffectOutcome};
use super::main_world_interactions::MainInteractionResult;
use super::*;
use mc121_rust::{
    effects::mob_effects::POISON,
    entity_state::EntityPhysicalState,
    game_event_context::{self, GameEventPost},
    item_use::{self, ItemUseClock, ItemUseHost, UseKind, UseSpec},
    player_effects::{self, PlayerEffectHost},
};

#[derive(Clone, Debug)]
struct NativeUse {
    uuid: [u8; 16],
    clock: ItemUseClock,
}
#[derive(Default)]
pub(super) struct MainItemUseRuntime {
    players: BTreeMap<i32, NativeUse>,
}
impl MainItemUseRuntime {
    pub fn register_native(&mut self, player: &PlayerState) -> Result<()> {
        ensure!(
            !self.players.contains_key(&player.entity_id),
            "item use player already registered"
        );
        self.players.insert(
            player.entity_id,
            NativeUse {
                uuid: player.profile.uuid,
                clock: ItemUseClock::default(),
            },
        );
        Ok(())
    }
    pub fn remove(&mut self, id: i32) {
        self.players.remove(&id);
    }
    /// The hand of an active use.
    pub fn used_hand(&self, id: i32) -> Option<i32> {
        self.players.get(&id).and_then(|player| player.clock.active.as_ref()).map(|active| active.hand)
    }
    pub fn is_using(&self, id: i32) -> bool {
        self.players.get(&id).is_some_and(|v| v.clock.is_using())
    }
}

/// Owners which only a remainder dropped by a finished use needs.
pub(super) struct UseDropOwners<'a> {
    pub world: &'a mut WorldBackend,
    pub entity_counter: &'a AtomicI32,
    pub game_time: i64,
    pub border: CollisionBorder,
}
struct NativeUseHost<'a> {
    players: &'a mut LivePlayers,
    infinite_materials: bool,
    entity_counter: Option<&'a AtomicI32>,
    /// Proved by certify_use_result for a remainder that fits nowhere.
    drop: Option<PlayerDrop>,
    id: i32,
    uuid: [u8; 16],
    position: Vec3,
    /// Only a finishing use has the body that its effects act on.
    body: Option<&'a EntityPhysicalState>,
    outcome: EffectOutcome,
    silent: bool,
    flags: u8,
    region: main_chunk_runtime::CurrentChunkQueryRegion,
    events: &'a broadcast::Sender<PlayerEvent>,
}
impl NativeUseHost<'_> {
    fn send(&self, recipients: Vec<i32>, packet: Packet) {
        let _ = self.events.send(PlayerEvent::WorldAudience {
            recipients: Arc::new(recipients),
            packets: Arc::new(vec![packet]),
        });
    }
    fn sound(
        &mut self,
        sound: i32,
        category: i32,
        volume: f32,
        pitch: f32,
        entity_sound: bool,
    ) -> Result<()> {
        // Entity.playSound's silence gate is inside the call, after the
        // caller has already evaluated its random pitch. Level.playSound's
        // Player.eat burp/inherited eat calls do not have this gate.
        if entity_sound && self.silent {
            return Ok(());
        }
        let seed = self.players.item_runtime.next_sound_seed()?;
        let mut w = Writer::new();
        w.varint(sound + 1)
            .varint(category)
            .i32((self.position.x * 8.) as i32)
            .i32((self.position.y * 8.) as i32)
            .i32((self.position.z * 8.) as i32)
            .f32(volume)
            .f32(pitch)
            .i64(seed);
        let range = f64::from(if volume > 1. { 16. * volume } else { 16. });
        let recipients = self
            .players
            .registry
            .snapshot()
            .into_iter()
            // Player.playSound leaves out the player, whose client plays the
            // sound itself.
            .filter(|p| !entity_sound || p.entity_id != self.id)
            .filter(|p| {
                let dx = p.position.x - self.position.x;
                let dy = p.position.y - self.position.y;
                let dz = p.position.z - self.position.z;
                dx * dx + dy * dy + dz * dz < range * range
            })
            .map(|p| p.entity_id)
            .collect();
        self.send(
            recipients,
            Packet {
                id: 0x68,
                payload: w.into_inner(),
            },
        );
        Ok(())
    }
    fn used_stat(&mut self, stack: &ItemStack) -> Result<()> {
        self.players.gameplay.require_supported_floor()?;
        let name =
            inventory::item_name(stack.item_id).context("used item registry name missing")?;
        let key =
            mc121_rust::player_stats::stat_key("minecraft:used", &format!("minecraft:{name}"))
                .context("used item statistic missing")?;
        self.players
            .gameplay
            .stats_mut(self.uuid)?
            .increment(key, 1)?;
        self.players.gameplay.award_scoreboard_stat(self.uuid, key, 1)?;
        Ok(())
    }
    fn container(&self) -> Result<SharedContainer> {
        Ok(self.players.containers.get(&self.id).context("item-use inventory missing")?.clone())
    }
    fn effects<T>(&mut self, step: impl FnOnce(&mut EffectHost<'_>) -> Result<T>) -> Result<()> {
        let mut body = self.body.context("item-use body missing")?.clone();
        self.outcome.apply(&mut body);
        let (_, outcome) = self.players.with_effects(self.id, &body, self.events, step);
        self.outcome.velocity = outcome.velocity.or(self.outcome.velocity);
        Ok(())
    }
    /// Shrink the hand and place the remainder as one menu transaction. None
    /// means that the hand no longer holds the finished stack; otherwise the
    /// remainder which has to be dropped after the finish callbacks. The
    /// ordinary menu tick publishes the changed slots.
    fn use_up(&mut self, stack: &ItemStack, spec: &UseSpec, hand: i32) -> Result<Option<ItemStack>> {
        if self.infinite_materials {
            return Ok(Some(ItemStack::empty()));
        }
        let mut used = spec.used_up()?;
        if spec.kind == UseKind::Potion {
            // The bottle comes after the effects: see `return_bottle`.
            used.remainder = ItemStack::empty();
        }
        let may_drop = self.drop.is_some();
        self.container()?.transact(|menu| {
            if menu.inventory.selected_stack(hand)? != stack {
                return Ok((None, vec![menu.full_sync()]));
            }
            let overflow = menu.use_up_hand_item(hand, used.consumed, used.remainder)?;
            if !used.drops_overflow || overflow.is_empty() {
                return Ok((Some(ItemStack::empty()), vec![]));
            }
            ensure!(may_drop, "item-use overflow changed after its preflight");
            Ok((Some(overflow), vec![]))
        })
    }
    /// The end of `PotionItem.finishUsingItem`. A player that the potion has
    /// killed gets a bottle that its death did not drop.
    fn return_bottle(&mut self, spec: &UseSpec, hand: i32) -> Result<()> {
        let kept = self.players.world_context.rules.boolean("keepInventory").context("keepInventory missing")?;
        if self.infinite_materials || self.players.is_dead(self.id) && !kept {
            return Ok(());
        }
        let bottle = spec.used_up()?.remainder;
        self.container()?.transact(|menu| {
            // A bottle that fits nowhere is lost, as in Java.
            menu.use_up_hand_item(hand, 0, bottle)?;
            Ok(((), vec![]))
        })
    }
    fn drop_overflow(&mut self, stack: ItemStack) -> Result<()> {
        if stack.is_empty() {
            return Ok(());
        }
        let container = self.container()?;
        let stats = self.players.gameplay.snapshot_player_stats(self.uuid)?;
        let LivePlayers { item_runtime, player_random, gameplay, .. } = &mut *self.players;
        let uuid = self.uuid;
        menu_action_with_items(
            &container,
            DropCommitOwner {
                runtime: item_runtime,
                player_random: player_random.get_mut(&self.id).context("actual item-use entity RNG missing")?,
                stats,
                entity_counter: self.entity_counter.context("item-use drop counter missing")?,
            },
            self.drop.take().context("item-use drop was not certified")?,
            |_| {
                Ok(ClickOutcome {
                    drops: vec![mc121_rust::container::DroppedStack { stack, around: false, trace_item: false }],
                    ..ClickOutcome::default()
                })
            },
            |_| Ok(()),
            || random_seed::create_random().map_err(anyhow::Error::from),
            DropCommitCallbacks {
                prepare: move |menu: &mut PlayerContainer, stats| {
                    let gameplay = gameplay;
                    let changes = menu.take_local_slot_changes();
                    gameplay.prepare_menu_commit(uuid, &menu.inventory, changes, stats)
                },
                before_spawn: || {},
                commit: |prepared: main_item_gameplay::PreparedGameplayMenu<'_>| prepared.commit(),
            },
        )
    }
    fn food_finish(&mut self, stack: &ItemStack, spec: &UseSpec) -> Result<()> {
        let life = self
            .players
            .player_lifecycle
            .get_mut(&self.uuid)
            .context("item-use lifecycle missing")?;
        let mut food = mc121_rust::survival::FoodData {
            food_level: life.food.level,
            saturation: life.food.saturation,
            exhaustion: life.food.exhaustion,
            tick_timer: life.food.tick_timer,
            last_food_level: 20,
        };
        food.eat_properties(spec.nutrition, spec.saturation);
        life.food.level = food.food_level;
        life.food.saturation = food.saturation;
        self.used_stat(stack)?;
        let pitch = self.players.item_runtime.world_random_mut().next_f32() * 0.1 + 0.9;
        self.sound(UseSpec::burp_sound(), 7, 0.5, pitch, false)?;
        self.players.gameplay.require_supported_floor()?; // actual empty CONSUME_ITEM criterion owner
        let random = self.players.item_runtime.world_random_mut();
        let pitch = 1. + (random.next_f32() - random.next_f32()) * 0.4;
        self.sound(spec.sound, 6, 1., pitch, false)?;
        if !spec.food_effects.is_empty() {
            self.effects(|host| {
                for (effect, probability) in &spec.food_effects {
                    if host.random()?.next_f32() < *probability {
                        player_effects::add_effect(host, effect.clone())?;
                    }
                }
                Ok(())
            })?;
        }
        // use_up has already run the ItemStack.consume and usingConvertsTo
        // inventory changes.
        self.game_event("minecraft:eat")
    }
}
impl ItemUseHost for NativeUseHost<'_> {
    fn use_flags(&mut self, hand: i32, using: bool) -> Result<()> {
        if using {
            self.flags = (self.flags | 1) & !2 | if hand == 1 { 2 } else { 0 };
        } else {
            self.flags &= !1;
        }
        self.players.registry.set_entity_data(
            self.id,
            8,
            MetadataValue::Byte(self.flags),
            false,
        )?;
        Ok(())
    }
    fn game_event(&mut self, name: &'static str) -> Result<()> {
        let radius = UseSpec::game_event_radius(name)?;
        let mut frame = self.players.gameplay.frame_current(
            &self.players.registry,
            &self.players.chunk_runtime.manager,
            true,
            self.region,
        );
        game_event_context::post_to_empty_registries(
            &mut frame,
            GameEventPost {
                position: self.position,
                notification_radius: radius,
            },
        )?;
        Ok(())
    }
    fn using_criterion(&mut self, _: &ItemStack) -> Result<()> {
        self.players.gameplay.require_supported_floor()
    }
    fn trigger_effects(&mut self, spec: &UseSpec, count: i32) -> Result<()> {
        if spec.kind.is_eaten() {
            if !spec.has_food {
                return Ok(());
            }
            let math = self
                .players
                .math_random
                .as_ref()
                .context("actual Math.random owner absent")?
                .clone();
            let random = self
                .players
                .player_random
                .get_mut(&self.id)
                .context("actual item-use entity RNG missing")?;
            // LivingEntity.spawnItemParticles, including Level.addParticle's
            // actual return-only server path. Each iteration consumes the
            // original three entity floats and one process-wide Math double.
            math.with_random(|global| {
                for _ in 0..count {
                    let _ = random.next_f32();
                    let _ = global.next_f64();
                    let _ = random.next_f32();
                    let _ = random.next_f32();
                }
                Ok(())
            })?;
            let volume = 0.5 + 0.5 * random.next_bounded_i32(2)? as f32;
            let pitch = (random.next_f32() - random.next_f32()) * 0.2 + 1.;
            self.sound(spec.sound, 7, volume, pitch, true)
        } else {
            let pitch = self.players.item_runtime.world_random_mut().next_f32() * 0.1 + 0.9;
            self.sound(spec.sound, 7, 0.5, pitch, true)
        }
    }
    fn complete_event(&mut self) -> Result<()> {
        let mut w = Writer::new();
        w.i32(self.id).u8(9);
        self.send(
            vec![self.id],
            Packet {
                id: 0x1f,
                payload: w.into_inner(),
            },
        );
        Ok(())
    }
    fn finish(&mut self, stack: &ItemStack, spec: &UseSpec, hand: i32) -> Result<()> {
        // The callbacks below read no inventory, so the only step that can
        // still be refused runs first.
        let Some(overflow) = self.use_up(stack, spec, hand)? else {
            return Ok(());
        };
        match spec.kind {
            UseKind::Potion => {
                self.players.gameplay.require_supported_floor()?;
                self.effects(|host| main_player_effects::consume(host, &spec.contents))?;
                self.used_stat(stack)?;
                self.return_bottle(spec, hand)?;
                self.game_event("minecraft:drink")
            }
            UseKind::OminousBottle => {
                self.players.gameplay.require_supported_floor()?;
                self.used_stat(stack)?;
                let block = |value: f64| value.floor() + 0.5;
                let centre = Vec3::new(block(self.position.x), block(self.position.y), block(self.position.z));
                self.players.play_player_sound(None, centre, "item.ominous_bottle.dispose", 1., self.events)?;
                self.effects(|host| main_player_effects::consume(host, &spec.contents))
            }
            UseKind::Food | UseKind::SuspiciousStew => {
                // The effects of a stew come before its food.
                if !spec.contents.is_empty() {
                    self.effects(|host| {
                        for effect in &spec.contents {
                            player_effects::add_effect(host, effect.clone())?;
                        }
                        Ok(())
                    })?;
                }
                if spec.has_food {
                    self.food_finish(stack, spec)
                } else {
                    Ok(())
                }
            }
            UseKind::Honey => {
                if spec.has_food {
                    self.food_finish(stack, spec)?;
                }
                self.players.gameplay.require_supported_floor()?; // second consume criterion in HoneyBottleItem
                self.used_stat(stack)?;
                self.effects(|host| player_effects::remove_effect(host, POISON))?;
                // Creative keeps the honey stack and gets no glass bottle.
                self.drop_overflow(overflow)
            }
            UseKind::Milk => {
                self.players.gameplay.require_supported_floor()?;
                self.used_stat(stack)?;
                self.effects(|host| player_effects::remove_all_effects(host))?;
                if !self.infinite_materials {
                    return self.drop_overflow(overflow);
                }
                // Milk calls createFilledResult(..., false): even creative
                // inserts a bucket while retaining the unshrunk milk stack.
                let mut bucket = ItemStack::new(item_use::item_id("bucket")?, 1)?;
                let container = self
                    .players
                    .containers
                    .get(&self.id)
                    .context("milk inventory missing")?
                    .clone();
                container.transact(|menu| {
                    ensure!(
                        menu.add_pickup_to_inventory(&mut bucket, true)?,
                        "creative Inventory.add did not accept milk remainder"
                    );
                    Ok(((), vec![]))
                })?;
                Ok(())
            }
        }
    }
}

impl LivePlayers {
    fn item_use_host<'a>(
        &'a mut self,
        id: i32,
        position: Vec3,
        silent: bool,
        region: main_chunk_runtime::CurrentChunkQueryRegion,
        events: &'a broadcast::Sender<PlayerEvent>,
    ) -> Result<NativeUseHost<'a>> {
        self.gameplay.require_supported_floor()?;
        let player = self.registry.get(id).context("item-use player missing")?;
        let uuid = player.profile.uuid;
        let life = self
            .player_lifecycle
            .get(&uuid)
            .context("item-use lifecycle missing")?;
        let infinite_materials = player.gamemode == 1;
        ensure!(
            matches!(player.gamemode, 0..=2)
                && life.abilities.instant_build == infinite_materials
                && life.dimension == "minecraft:overworld",
            "item-use native player source unavailable"
        );
        let flags = match player.entity_data.get(8) {
            Some(MetadataValue::Byte(v)) => *v,
            _ => bail!("item-use synchronized flags unavailable"),
        };
        Ok(NativeUseHost {
            players: self,
            infinite_materials,
            entity_counter: None,
            drop: None,
            id,
            uuid,
            position,
            body: None,
            outcome: EffectOutcome::default(),
            silent,
            flags,
            region,
            events,
        })
    }
    /// Certify the chunks one use callback can reach around the player.
    fn item_use_region(
        &mut self,
        world: &mut WorldBackend,
        position: Vec3,
        now: i64,
        events: &broadcast::Sender<PlayerEvent>,
    ) -> Result<main_chunk_runtime::CurrentChunkQueryRegion> {
        self.require_current_native_source(world)?;
        let chunk = |value: f64| (value.floor() as i32).div_euclid(16);
        self.chunk_runtime.certify_current_query_region(
            world,
            &mut self.chunk_transports,
            events,
            now,
            (chunk(position.x - 17.), chunk(position.z - 17.)),
            (chunk(position.x + 17.), chunk(position.z + 17.)),
        )
    }
    /// Stop the client's predicted use and restore the slot it was using.
    fn correct_item_use(&mut self, id: i32, hand: i32, events: &broadcast::Sender<PlayerEvent>) -> Result<()> {
        let Some(player) = self.registry.get(id) else {
            return Ok(());
        };
        let flags = match player.entity_data.get(8) {
            Some(MetadataValue::Byte(flags)) => *flags,
            _ => 0,
        };
        let idle = MetadataValue::Byte(flags & !1);
        self.registry.set_entity_data(id, 8, idle.clone(), false)?;
        if let Some(packet) = mc121_rust::metadata::encode_values(id, &[(8, idle)])? {
            let _ = events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(vec![id]),
                packets: Arc::new(vec![packet]),
            });
        }
        self.containers
            .get(&id)
            .context("item-use inventory missing")?
            .transact(|menu| Ok(((), vec![menu.resync_hand_slot(hand)?])))
    }
    /// Give up an active use without any finish or release callback.
    fn abandon_item_use(
        &mut self,
        id: i32,
        clock: &mut ItemUseClock,
        reason: &anyhow::Error,
        events: &broadcast::Sender<PlayerEvent>,
    ) -> Result<()> {
        log_refusal(id, reason);
        match clock.active.take() {
            Some(active) => self.correct_item_use(id, active.hand, events),
            None => Ok(()),
        }
    }
    /// Everything a finishing use of a player without infinite materials can
    /// refuse, before the client is told that it completed. The stack itself
    /// is only changed by use_up.
    fn certify_use_result(
        &mut self,
        id: i32,
        stack: &ItemStack,
        spec: &UseSpec,
        hand: i32,
        physical: &EntityPhysicalState,
        owners: UseDropOwners<'_>,
        events: &broadcast::Sender<PlayerEvent>,
    ) -> Result<Option<PlayerDrop>> {
        let used = spec.used_up()?;
        let mut menu = self
            .containers
            .get(&id)
            .context("item-use inventory missing")?
            .read(|menu| menu.clone())?;
        ensure!(menu.inventory.selected_stack(hand)? == stack, "used hand changed");
        let overflow = menu.use_up_hand_item(hand, used.consumed, used.remainder)?;
        if !used.drops_overflow || overflow.is_empty() {
            return Ok(None);
        }
        self.certify_player_drop(
            owners.world,
            physical.uuid,
            physical.position,
            physical.pose,
            owners.game_time,
            owners.border,
            events,
        )
        .map(Some)
    }
    pub(super) fn tick_item_use_body(
        &mut self,
        id: i32,
        physical: &EntityPhysicalState,
        region: main_chunk_runtime::CurrentChunkQueryRegion,
        events: &broadcast::Sender<PlayerEvent>,
        owners: UseDropOwners<'_>,
    ) -> Result<EffectOutcome> {
        let Some(mut runtime) = self.item_use_runtime.players.remove(&id) else {
            return Ok(EffectOutcome::default());
        };
        let mut outcome = EffectOutcome::default();
        let entity_counter = owners.entity_counter;
        let result = (|| {
            ensure!(
                runtime.uuid == physical.uuid,
                "item-use physical identity changed"
            );
            if let Some(active) = runtime.clock.active.clone() {
                let stack = self
                    .containers
                    .get(&id)
                    .context("active-use inventory missing")?
                    .read(|m| m.inventory.selected_stack(active.hand).cloned())??;
                let prepared = UseSpec::for_active_stack(&stack).and_then(|spec| {
                    let infinite = self
                        .item_use_host(id, physical.position_vec(), physical.silent, region, events)?
                        .infinite_materials;
                    let finishing = active.remaining == 1 && stack.item_id == active.item_id;
                    let drop = match &spec {
                        Some(spec) if finishing && !infinite => {
                            self.certify_use_result(id, &stack, spec, active.hand, physical, owners, events)?
                        }
                        _ => None,
                    };
                    Ok((spec, drop))
                });
                let (spec, drop) = match prepared {
                    Ok(prepared) => prepared,
                    Err(error) => return self.abandon_item_use(id, &mut runtime.clock, &error, events),
                };
                let mut host =
                    self.item_use_host(id, physical.position_vec(), physical.silent, region, events)?;
                (host.drop, host.entity_counter) = (drop, Some(entity_counter));
                host.body = Some(physical);
                let ticked = runtime.clock.tick(&stack, spec.as_ref(), &mut host);
                outcome = host.outcome;
                ticked?;
            }
            Ok(())
        })();
        self.item_use_runtime.players.insert(id, runtime);
        result.map(|()| outcome)
    }
}
fn log_refusal(id: i32, reason: &anyhow::Error) {
    eprintln!("{}", json!({"event":"item_use_refused","entity_id":id,"reason":format!("{reason:#}")}));
}
impl Server {
    /// Player.canEat and every missing owner refuse a use without an error;
    /// the client then loses its predicted use animation again.
    pub(super) async fn request_food_drink_use(
        &self,
        id: i32,
        hand: i32,
    ) -> Result<MainInteractionResult> {
        let result = self.start_food_drink_use(id, hand).await?;
        if matches!(result, MainInteractionResult::Rejected | MainInteractionResult::Unsupported) {
            let mut players = self.players.write().map_err(|_| anyhow!("players poisoned"))?;
            if !players.item_use_runtime.is_using(id) {
                players.correct_item_use(id, hand, &self.entity_events)?;
            }
        }
        Ok(result)
    }
    async fn start_food_drink_use(
        &self,
        id: i32,
        hand: i32,
    ) -> Result<MainInteractionResult> {
        ensure!((0..=1).contains(&hand), "invalid use hand");
        let now = self
            .clock
            .read()
            .map_err(|_| anyhow!("clock poisoned"))?
            .game_time;
        let mut world = self.world.write().await;
        let mut players = self
            .players
            .write()
            .map_err(|_| anyhow!("players poisoned"))?;
        let Some(player) = players.registry.get(id).cloned() else {
            return Ok(MainInteractionResult::Rejected);
        };
        if player.gamemode == 3 {
            return Ok(MainInteractionResult::Pass);
        }
        let stack = players
            .containers
            .get(&id)
            .context("use inventory missing")?
            .read(|m| m.inventory.selected_stack(hand).cloned())??;
        let spec = match UseSpec::for_stack(&stack) {
            Ok(Some(spec)) => spec,
            Ok(None) => return Ok(MainInteractionResult::Pass),
            Err(error) => {
                log_refusal(id, &error);
                return Ok(MainInteractionResult::Unsupported);
            }
        };
        if !players.native_body_ready.contains(&id)
            || !players.item_use_runtime.players.contains_key(&id)
        {
            return Ok(MainInteractionResult::Unsupported);
        }
        let position = Vec3::new(player.position.x, player.position.y, player.position.z);
        let region = match players.item_use_region(&mut world, position, now, &self.entity_events) {
            Ok(region) => region,
            Err(error) => {
                log_refusal(id, &error);
                return Ok(MainInteractionResult::Unsupported);
            }
        };
        let mut runtime = players
            .item_use_runtime
            .players
            .remove(&id)
            .expect("validated item-use owner");
        let result = (|| {
            let mut host = players.item_use_host(
                id,
                position,
                matches!(
                    player.entity_data.get(4),
                    Some(MetadataValue::Boolean(true))
                ),
                region,
                &self.entity_events,
            )?;
            if spec.kind.is_eaten() {
                let life = host
                    .players
                    .player_lifecycle
                    .get(&runtime.uuid)
                    .context("food lifecycle missing")?;
                if !(life.abilities.invulnerable || spec.always_eat || life.food.level < 20) {
                    return Ok(MainInteractionResult::Rejected);
                }
            }
            runtime.clock.start(hand, &stack, &spec, &mut host)?;
            Ok(MainInteractionResult::Applied)
        })();
        let result = result.or_else(|error: anyhow::Error| {
            players.abandon_item_use(id, &mut runtime.clock, &error, &self.entity_events)?;
            Ok(MainInteractionResult::Unsupported)
        });
        players.item_use_runtime.players.insert(id, runtime);
        result
    }
    /// `handleSetCarriedItem`: another slot ends a use of the main hand.
    pub(super) async fn select_hotbar_slot(&self, id: i32, container: &SharedContainer, slot: i16) -> Result<()> {
        let changed = container.transact(|menu| {
            let before = menu.inventory.selected_hotbar();
            menu.inventory.set_selected_hotbar(slot)?;
            Ok((menu.inventory.selected_hotbar() != before, vec![]))
        })?;
        let main_hand = self.players.read().map_err(|_| anyhow!("players poisoned"))?.item_use_runtime.used_hand(id) == Some(0);
        if changed && main_hand { self.release_item_use(id).await?; }
        Ok(())
    }
    pub(super) async fn release_item_use(&self, id: i32) -> Result<()> {
        let now = self
            .clock
            .read()
            .map_err(|_| anyhow!("clock poisoned"))?
            .game_time;
        let mut world = self.world.write().await;
        let mut players = self
            .players
            .write()
            .map_err(|_| anyhow!("players poisoned"))?;
        let Some(player) = players.registry.get(id).cloned() else {
            return Ok(());
        };
        if !players.item_use_runtime.is_using(id) {
            return Ok(());
        }
        let position = Vec3::new(player.position.x, player.position.y, player.position.z);
        let region = players.item_use_region(&mut world, position, now, &self.entity_events);
        let mut runtime = players
            .item_use_runtime
            .players
            .remove(&id)
            .context("release item-use owner missing")?;
        let result = region.and_then(|region| {
            let mut host = players.item_use_host(
                id,
                position,
                matches!(
                    player.entity_data.get(4),
                    Some(MetadataValue::Boolean(true))
                ),
                region,
                &self.entity_events,
            )?;
            runtime.clock.stop(&mut host)
        });
        let result = result.or_else(|error| {
            players.abandon_item_use(id, &mut runtime.clock, &error, &self.entity_events)
        });
        players.item_use_runtime.players.insert(id, runtime);
        result
    }
}
