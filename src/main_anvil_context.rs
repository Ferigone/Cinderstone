//! Detached views of the actual native anvil owners and their one-shot commit.
//!
//! The outer Main transaction holds the real Level/player/container locks. A
//! host stage owns only proposals and observations. Its publication capability
//! prepares every fallible callback and seals the one actual commit before UI
//! adoption. The outer same-owner transaction then commits it infallibly once;
//! this host queues no packet and never drains a network writer.
use super::{
    main_anvil_dispatch::ActualAnvilAccess, main_item_gameplay::MainItemGameplay,
    main_workstation_components,
};
use anyhow::{ensure, Context, Result};
use mc121_rust::{
    container::{ContainerClick, DroppedStack, PlayerContainer},
    container_workstation_anvil::{AnvilMenuAction, AnvilMenuHost, AnvilMenuToken, AnvilPhase},
    inventory::{ItemStack, PlayerInventory},
    item_names,
    nbt::JavaString,
    player_data::ExperienceData,
    random::LegacyRandomSource,
    workstations::{
        anvil::{AnvilContext, AnvilEnchantmentSession, AnvilEnchantmentSnapshot, AnvilPlayer, AnvilWorldAccess},
        anvil_enchantments,
        menu::{SyncEvent, WorkstationAccess, WorkstationKind},
    },
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NativeAnvilBinding {
    pub(super) player_id: i32,
    pub(super) player_uuid: [u8; 16],
    pub(super) position: (i32, i32, i32),
    pub(super) window_id: u8,
    pub(super) dimension: String,
}

/// Ephemeral observation of the locked real gameplay owner. Copying this
/// value copies a certificate, never a registry or advancement/stat owner.
/// The publication callback must validate it against the same still-locked
/// owner before preparing actual callbacks and committing their effects.
#[derive(Clone, Copy, Debug)]
pub(super) struct NativeAnvilGameplayCertificate {
    owner_address: usize,
}
impl NativeAnvilGameplayCertificate {
    pub(super) fn new(gameplay: &MainItemGameplay) -> Result<Self> {
        gameplay.require_supported_floor()?;
        Ok(Self {
            owner_address: gameplay as *const MainItemGameplay as usize,
        })
    }
    pub(super) fn validate(self, gameplay: &MainItemGameplay) -> Result<()> {
        ensure!(
            self.owner_address == gameplay as *const MainItemGameplay as usize,
            "native anvil gameplay certificate belongs to another actual owner"
        );
        gameplay.require_supported_floor()
    }
}

/// Component identities the workstation menus cannot compare yet.
pub(super) fn require_anvil_stack_context(stack: &ItemStack) -> Result<()> {
    main_workstation_components::require_supported_stack(stack)
}
/// A refusal of the menu action, not a broken menu: the client is resynced.
pub(super) fn is_anvil_refusal(error: &anyhow::Error) -> bool {
    error.is::<item_names::UnsupportedText>()
        || error.is::<main_workstation_components::UnsupportedFoodIdentity>()
}
pub(super) fn require_anvil_inventory_context(inventory: &PlayerInventory) -> Result<()> {
    for stack in inventory.slots().iter().chain([inventory.carried()]) {
        require_anvil_stack_context(stack)?;
    }
    Ok(())
}
pub(super) fn require_anvil_prediction_context(click: &ContainerClick) -> Result<()> {
    for stack in click.changed_slots.values().chain([&click.carried]) {
        require_anvil_stack_context(stack)?;
    }
    Ok(())
}

/// Observations retain the actual inventory at each source callback boundary.
/// InventoryChanged captures BEFORE its one Inventory.setChanged increment.
/// Returned observations are receipts, never instructions to repeat an effect.
#[derive(Clone, Debug)]
pub(super) enum NativeAnvilEvent {
    Sync {
        event: SyncEvent,
        phase: AnvilPhase,
        inventory: PlayerInventory,
    },
    InventoryChanged {
        phase: AnvilPhase,
        inventory: PlayerInventory,
    },
    InputChanged {
        phase: AnvilPhase,
        inventory: PlayerInventory,
    },
    Drop {
        owned: DroppedStack,
        phase: AnvilPhase,
        inventory: PlayerInventory,
    },
    LevelEvent {
        event: i32,
        data: i32,
        position: (i32, i32, i32),
        phase: AnvilPhase,
        inventory: PlayerInventory,
    },
}
impl NativeAnvilEvent {
    pub(super) fn phase(&self) -> &AnvilPhase {
        match self {
            Self::Sync { phase, .. }
            | Self::InventoryChanged { phase, .. }
            | Self::InputChanged { phase, .. }
            | Self::Drop { phase, .. }
            | Self::LevelEvent { phase, .. } => phase,
        }
    }
    pub(super) fn inventory(&self) -> &PlayerInventory {
        match self {
            Self::Sync { inventory, .. }
            | Self::InventoryChanged { inventory, .. }
            | Self::InputChanged { inventory, .. }
            | Self::Drop { inventory, .. }
            | Self::LevelEvent { inventory, .. } => inventory,
        }
    }
}

/// The world as it is without the block edit of a take, or what that edit does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnvilWear {
    /// The edit has no owner, so the anvil keeps its state.
    Unavailable,
    /// The next wear draw may change the block.
    Ready,
    Damaged(u32),
    Destroyed,
}

/// The draw of `AnvilMenu.onTake` with its chance of 12 percent.
pub(super) fn wears(random: &mut LegacyRandomSource) -> bool {
    random.next_f32() < 0.12
}

#[derive(Clone, Debug)]
pub(super) struct NativeAnvilStage {
    pub(super) inventory: PlayerInventory,
    pub(super) player_random: LegacyRandomSource,
    pub(super) instabuild: bool,
    pub(super) experience: ExperienceData,
    pub(super) block: u32,
    pub(super) wear: AnvilWear,
    pub(super) events: Vec<NativeAnvilEvent>,
}

type Publication<'a> =
    dyn FnOnce(NativeAnvilStage, AnvilMenuToken, AnvilMenuAction) -> Result<()> + 'a;
type CommitCapability<'a> = Rc<RefCell<Option<Box<Publication<'a>>>>>;

/// Ephemeral synchronous capability: never retained in LivePlayers or across
/// await. Rc shares only immutable observations and this one-shot capability;
/// every mutable owner proposal is copied into begin_stage's owned stage.
pub(super) struct NativeAnvilHost<'a> {
    binding: NativeAnvilBinding,
    access: Rc<ActualAnvilAccess>,
    stage: NativeAnvilStage,
    phase: Option<AnvilPhase>,
    prepared: Option<(AnvilMenuToken, AnvilMenuAction)>,
    publish: CommitCapability<'a>,
}
impl<'a> NativeAnvilHost<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        binding: NativeAnvilBinding,
        access: ActualAnvilAccess,
        inventory: PlayerInventory,
        player_random: LegacyRandomSource,
        instabuild: bool,
        experience: ExperienceData,
        block: u32,
        wear: AnvilWear,
        _gameplay: NativeAnvilGameplayCertificate,
        publish: impl FnOnce(NativeAnvilStage, AnvilMenuToken, AnvilMenuAction) -> Result<()> + 'a,
    ) -> Result<Self> {
        ensure!(
            binding.dimension == "minecraft:overworld" && binding.window_id != 0,
            "native anvil requires its actual external Overworld binding"
        );
        ensure!(
            experience.level >= 0,
            "invalid actual player experience level"
        );
        require_anvil_inventory_context(&inventory)?;
        Ok(Self {
            binding,
            access: Rc::new(access),
            stage: NativeAnvilStage {
                inventory,
                player_random,
                instabuild,
                experience,
                block,
                wear,
                events: Vec::new(),
            },
            phase: None,
            prepared: None,
            publish: Rc::new(RefCell::new(Some(Box::new(publish)))),
        })
    }
    fn require_staged(&self) -> Result<()> {
        ensure!(
            self.prepared.is_some(),
            "anvil callback requires a detached source action"
        );
        Ok(())
    }
    fn stage_wear(&mut self, wear: AnvilWear, block: u32) -> Result<()> {
        self.require_staged()?;
        if self.stage.wear == AnvilWear::Unavailable {
            super::main_world_interactions::report_once("anvil_wear_unavailable", "the edit of the worn anvil has no owner");
            return Ok(());
        }
        ensure!(self.stage.wear == AnvilWear::Ready, "an anvil wears only once in one action");
        self.stage.wear = wear;
        self.stage.block = block;
        Ok(())
    }
    fn require_phase(phase: &AnvilPhase) -> Result<()> {
        for item in phase
            .inputs
            .iter()
            .chain([&phase.result_preview, &phase.carried])
        {
            require_anvil_stack_context(item)?;
        }
        Ok(())
    }
}
impl AnvilContext for NativeAnvilHost<'_> {
    fn enchantment_snapshot(&self) -> Result<Option<AnvilEnchantmentSnapshot>> {
        Ok(Some(anvil_enchantments::snapshot()))
    }
    fn validate_enchantment_snapshot(&self, snapshot: Option<&AnvilEnchantmentSnapshot>) -> Result<()> {
        anvil_enchantments::validate_snapshot(snapshot)
    }
    fn begin_enchantment_merge(
        &mut self,
        base: &ItemStack,
        addition: &ItemStack,
        _: &AnvilEnchantmentSnapshot,
    ) -> Result<Box<dyn AnvilEnchantmentSession>> {
        self.require_staged()?;
        anvil_enchantments::begin_merge(base, addition)
    }
    fn is_valid_repair_item(&mut self, base: &ItemStack, addition: &ItemStack) -> Result<bool> {
        self.require_staged()?;
        item_names::is_valid_repair_item(base, addition)
    }
    fn hover_name(&mut self, item: &ItemStack) -> Result<JavaString> {
        self.require_staged()?;
        item_names::hover_name(item)
    }
}
impl WorkstationAccess for NativeAnvilHost<'_> {
    fn block_matches(&self, kind: WorkstationKind) -> Result<bool> {
        self.access.block_matches(kind)
    }
    fn player_can_interact_with_block(&self, additional_range: f64) -> Result<bool> {
        self.access.player_can_interact_with_block(additional_range)
    }
}
impl AnvilWorldAccess for NativeAnvilHost<'_> {
    type BlockState = u32;
    fn block_state(&mut self) -> Result<u32> {
        self.require_staged()?;
        Ok(self.stage.block)
    }
    fn is_anvil(&self, state: &u32) -> Result<bool> {
        Ok(super::main_anvil_dispatch::is_anvil(*state))
    }
    fn player_random_next_float(&mut self) -> Result<f32> {
        self.require_staged()?;
        Ok(self.stage.player_random.next_f32())
    }
    fn damaged_state(&self, state: &u32) -> Result<Option<u32>> {
        super::main_falling_block_damage::damaged_anvil_state(*state)
    }
    fn destroy_block_without_drop(&mut self) -> Result<()> {
        self.stage_wear(AnvilWear::Destroyed, 0)
    }
    fn set_block(&mut self, state: u32, flags: i32) -> Result<()> {
        ensure!(flags == 2, "anvil wear changed its block flags");
        self.stage_wear(AnvilWear::Damaged(state), state)
    }
    fn level_event(&mut self, event: i32, data: i32) -> Result<()> {
        self.require_staged()?;
        ensure!(
            matches!(event, 1029 | 1030) && data == 0,
            "native anvil world callback is outside the finish path"
        );
        // An anvil that stays in the world must not sound destroyed.
        let event = if self.stage.wear == AnvilWear::Unavailable { 1030 } else { event };
        let phase = self
            .phase
            .clone()
            .context("anvil level event has no source menu phase")?;
        self.stage.events.push(NativeAnvilEvent::LevelEvent {
            event,
            data,
            position: self.binding.position,
            phase,
            inventory: self.stage.inventory.clone(),
        });
        Ok(())
    }
}
impl AnvilMenuHost for NativeAnvilHost<'_> {
    type Binding = NativeAnvilBinding;
    fn binding(&self) -> &Self::Binding {
        &self.binding
    }
    fn begin_stage(&self, token: AnvilMenuToken, action: AnvilMenuAction) -> Result<Self> {
        ensure!(
            self.prepared.is_none() && self.publish.borrow().is_some(),
            "native anvil host is not a fresh live commit capability"
        );
        let mut stage = self.stage.clone();
        stage.events.clear();
        Ok(Self {
            binding: self.binding.clone(),
            access: self.access.clone(),
            stage,
            phase: None,
            prepared: Some((token, action)),
            publish: self.publish.clone(),
        })
    }
    fn publish_stage(&mut self, staged: Self, token: AnvilMenuToken) -> Result<()> {
        let (expected, action) = staged
            .prepared
            .context("native anvil publication has no detached action")?;
        ensure!(
            self.prepared.is_none()
                && expected == token
                && self.binding == staged.binding
                && Rc::ptr_eq(&self.publish, &staged.publish)
                && Rc::ptr_eq(&self.access, &staged.access),
            "native anvil publication owner/token mismatch"
        );
        require_anvil_inventory_context(&staged.stage.inventory)?;
        // take() prevents callback reentry or reuse even if real preflight
        // rejects the candidate. A caller constructs a fresh host for retry.
        let publish = self
            .publish
            .borrow_mut()
            .take()
            .context("native anvil actual publication already consumed")?;
        publish(staged.stage.clone(), token, action)?;
        // The actual same-owner commit is sealed; no fallible work follows.
        // The kernel installs its private UI, then the outer transaction
        // applies that one infallible commit and queues its ordered outbox.
        self.stage = staged.stage;
        self.phase = staged.phase;
        Ok(())
    }
    fn inventory(&self) -> &PlayerInventory {
        &self.stage.inventory
    }
    fn inventory_mut(&mut self) -> &mut PlayerInventory {
        &mut self.stage.inventory
    }
    fn player(&self) -> Result<AnvilPlayer> {
        Ok(AnvilPlayer {
            instabuild: self.stage.instabuild,
            experience_level: self.stage.experience.level,
        })
    }
    fn preflight_menu_action(&mut self, _: AnvilMenuAction) -> Result<()> {
        self.require_staged()?;
        require_anvil_inventory_context(&self.stage.inventory)
    }
    fn observe_menu_phase(&mut self, phase: &AnvilPhase) -> Result<()> {
        self.require_staged()?;
        Self::require_phase(phase)?;
        self.phase = Some(phase.clone());
        Ok(())
    }
    fn stage_sync_events(&mut self, events: Vec<SyncEvent>, phase: &AnvilPhase) -> Result<()> {
        self.observe_menu_phase(phase)?;
        for event in events {
            self.stage.events.push(NativeAnvilEvent::Sync {
                event,
                phase: phase.clone(),
                inventory: self.stage.inventory.clone(),
            });
        }
        Ok(())
    }
    fn input_container_set_changed(&mut self, phase: &AnvilPhase) -> Result<()> {
        self.observe_menu_phase(phase)?;
        // Source constructor installs no SimpleContainer listeners. The actual
        // Main gameplay certificate rejects a different/reentrant profile.
        self.stage.events.push(NativeAnvilEvent::InputChanged {
            phase: phase.clone(),
            inventory: self.stage.inventory.clone(),
        });
        Ok(())
    }
    fn player_inventory_set_changed(&mut self, phase: &AnvilPhase) -> Result<()> {
        self.observe_menu_phase(phase)?;
        self.stage.events.push(NativeAnvilEvent::InventoryChanged {
            phase: phase.clone(),
            inventory: self.stage.inventory.clone(),
        });
        self.stage.inventory.set_changed();
        Ok(())
    }
    fn give_experience_levels(&mut self, delta: i32, phase: &AnvilPhase) -> Result<()> {
        self.observe_menu_phase(phase)?;
        ensure!(delta <= 0, "an anvil only takes levels");
        mc121_rust::experience::take_experience_levels(&mut self.stage.experience, delta);
        Ok(())
    }
    fn add_to_player_inventory(
        &mut self,
        stack: &mut ItemStack,
        phase: &AnvilPhase,
    ) -> Result<bool> {
        self.observe_menu_phase(phase)?;
        require_anvil_stack_context(stack)?;
        // Detached wrapper delegates to the existing native Inventory.add;
        // it neither creates another live inventory nor changes window0 sync.
        let mut inventory = PlayerContainer::from_inventory(self.stage.inventory.clone());
        let accepted = inventory.add_pickup_to_inventory(stack, self.stage.instabuild)?;
        self.stage.inventory = inventory.inventory;
        Ok(accepted)
    }
    fn stage_drop(&mut self, owned: DroppedStack, phase: &AnvilPhase) -> Result<()> {
        self.observe_menu_phase(phase)?;
        require_anvil_stack_context(&owned.stack)?;
        self.stage.events.push(NativeAnvilEvent::Drop {
            owned,
            phase: phase.clone(),
            inventory: self.stage.inventory.clone(),
        });
        Ok(())
    }
    fn quickcraft_iteration_order(&self, selected: &[usize]) -> Result<Vec<usize>> {
        // Java walks a HashSet of Slots hashed by identity, so any order is one
        // of its orders, and the count per slot does not depend on it.
        Ok(selected.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::main_item_gameplay::GameplaySourceScope;
    use mc121_rust::{
        container::{ClickType, ContainerClick},
        container_workstation_anvil::AnvilMenu,
        crafting::RecipeBook,
        entity::{PlayerProfile, PlayerState, Position},
        inventory::{self, Component},
        protocol::Writer,
        runtime_world::RuntimeWorld,
        world::FlatWorld,
    };
    use std::collections::BTreeMap;

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::new(RecipeBook::vanilla().item_id(name).unwrap(), count).unwrap()
    }
    fn int_component(stack: &mut ItemStack, id: i32, value: i32) {
        let mut fields = Writer::new();
        fields.varint(value);
        stack.components.retain(|entry| entry.type_id != id);
        stack.components.push(Component {
            type_id: id,
            data: fields.into_inner(),
        });
        stack.normalize_patch();
    }
    fn click(window: u8, state: i32, slot: i16) -> ContainerClick {
        ContainerClick {
            window_id: window,
            state_id: state,
            slot,
            button: 0,
            kind: ClickType::Pickup,
            changed_slots: BTreeMap::new(),
            carried: ItemStack::empty(),
        }
    }
    struct Fixture {
        world: RuntimeWorld,
        player: PlayerState,
        gameplay: MainItemGameplay,
        binding: NativeAnvilBinding,
        actual: Rc<RefCell<NativeAnvilStage>>,
        fail_publish: Rc<RefCell<bool>>,
        publications: Rc<RefCell<usize>>,
    }
    impl Fixture {
        fn new() -> Result<Self> {
            let mut world = FlatWorld::new(0, 1, 2, 3, 0);
            let block = inventory::item_default_block_state(item("anvil", 1).item_id).unwrap();
            world.set_block(0, 64, 0, block);
            let player = PlayerState::new(
                42,
                PlayerProfile::offline("AnvilOwner")?,
                Position {
                    x: 0.5,
                    y: 64.,
                    z: 1.5,
                    yaw: 0.,
                    pitch: 0.,
                    on_ground: true,
                },
            )?;
            let mut inventory = PlayerInventory::new();
            let mut sword = item("iron_sword", 1);
            int_component(&mut sword, 3, 200);
            inventory.set_creative_slot(9, sword)?;
            inventory.set_creative_slot(10, item("iron_ingot", 2))?;
            let binding = NativeAnvilBinding {
                player_id: 42,
                player_uuid: player.profile.uuid,
                position: (0, 64, 0),
                window_id: 7,
                dimension: "minecraft:overworld".into(),
            };
            Ok(Self {
                world: RuntimeWorld::Fixture(world),
                player,
                gameplay: MainItemGameplay::new(GameplaySourceScope::NativeFixtureEmptyCriteria),
                binding,
                actual: Rc::new(RefCell::new(NativeAnvilStage {
                    inventory,
                    player_random: LegacyRandomSource::new(2718),
                    instabuild: true,
                    experience: ExperienceData { level: 37, total: 2500, progress: 0.25 },
                    block,
                    wear: AnvilWear::Ready,
                    events: Vec::new(),
                })),
                fail_publish: Rc::new(RefCell::new(false)),
                publications: Rc::new(RefCell::new(0)),
            })
        }
        fn host(&mut self) -> Result<NativeAnvilHost<'static>> {
            let stage = self.actual.borrow().clone();
            let certificate = NativeAnvilGameplayCertificate::new(&self.gameplay)?;
            // This fixture commits only its detached owner record. Production
            // additionally validates the same actual gameplay owner and stages
            // ItemEntity/world/stat/listener owners under Main's real locks.
            let actual = self.actual.clone();
            let fail = self.fail_publish.clone();
            let publications = self.publications.clone();
            NativeAnvilHost::new(
                self.binding.clone(),
                super::super::main_anvil_dispatch::anvil_access(
                    &mut self.world,
                    &self.player,
                    self.binding.position,
                )?,
                stage.inventory,
                stage.player_random,
                stage.instabuild,
                stage.experience,
                stage.block,
                stage.wear,
                certificate,
                move |next, _, _| {
                    ensure!(!*fail.borrow(), "fixture rejects all actual publication");
                    *actual.borrow_mut() = next;
                    *publications.borrow_mut() += 1;
                    Ok(())
                },
            )
        }
        fn take(&mut self, menu: &mut AnvilMenu<NativeAnvilBinding>, slot: i16) -> Result<()> {
            menu.click(
                menu.token(),
                &click(7, menu.state_id(), slot),
                &mut self.host()?,
            )?;
            Ok(())
        }
    }

    #[test]
    fn native_context_creative_repair_stages_phases_once_and_rejects_late_publish() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let mut menu = AnvilMenu::new(7, &fixture.host()?)?;
        menu.initialize(&mut fixture.host()?)?;
        fixture.take(&mut menu, 3)?; // canonical9 -> cursor
        {
            let actual = fixture.actual.borrow();
            let dirty = actual
                .events
                .iter()
                .filter_map(|event| match event {
                    NativeAnvilEvent::InventoryChanged { inventory, .. } => {
                        Some(inventory.get_times_changed())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(
                !dirty.is_empty(),
                "actual player slot invokes Inventory.setChanged"
            );
            assert_eq!(dirty[0], 0, "event observes the pre-increment owner");
            for pair in dirty.windows(2) {
                assert_eq!(pair[1], pair[0].wrapping_add(1));
            }
            assert_eq!(
                actual.inventory.get_times_changed(),
                dirty.last().unwrap().wrapping_add(1)
            );
        }
        fixture.take(&mut menu, 0)?; // actual input0
        fixture.take(&mut menu, 4)?; // canonical10 -> cursor
        fixture.take(&mut menu, 1)?; // actual input1
        assert!(!menu.phase().result_preview.is_empty());
        let before_token = menu.token();
        let before_phase = menu.phase();
        let before = fixture.actual.borrow().clone();
        let publications = *fixture.publications.borrow();
        *fixture.fail_publish.borrow_mut() = true;
        assert!(fixture.take(&mut menu, 2).is_err());
        assert_eq!(menu.token(), before_token);
        assert_eq!(menu.phase().inputs, before_phase.inputs);
        assert_eq!(menu.phase().result_preview, before_phase.result_preview);
        assert_eq!(
            fixture.actual.borrow().inventory.slots(),
            before.inventory.slots()
        );
        assert_eq!(*fixture.publications.borrow(), publications);
        *fixture.fail_publish.borrow_mut() = false;
        fixture.take(&mut menu, 2)?;
        let actual = fixture.actual.borrow();
        assert_eq!(menu.carried().item_id, item("iron_sword", 1).item_id);
        assert_eq!(menu.carried().damage_value()?, 76); // two floor(250/4) repairs
        assert_eq!(actual.experience.level, 37); // actual creative XP is read, unchanged
        assert_eq!(
            actual.player_random.state48(),
            before.player_random.state48()
        );
        let events = &actual.events;
        assert!(events.iter().any(
            |event| matches!(event, NativeAnvilEvent::InputChanged { phase, .. }
            if phase.carried.item_id == item("iron_sword", 1).item_id)
        ));
        assert!(events.iter().any(|event| matches!(
            event,
            NativeAnvilEvent::LevelEvent {
                event: 1030,
                data: 0,
                ..
            }
        )));
        let counters = events
            .iter()
            .filter_map(|event| match event {
                NativeAnvilEvent::InventoryChanged { inventory, .. } => {
                    Some(inventory.get_times_changed())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        for pair in counters.windows(2) {
            assert_eq!(pair[1], pair[0].wrapping_add(1));
        }
        assert_eq!(
            actual.inventory.get_times_changed(),
            before
                .inventory
                .get_times_changed()
                .wrapping_add(counters.len() as i32)
        );
        Ok(())
    }

    fn enchanted(name: &str, enchantments: &[(&str, i32)]) -> ItemStack {
        let mut stack = item(name, 1);
        for (enchantment, level) in enchantments {
            mc121_rust::loot::enchant::enchant(&mut stack, enchantment, *level).unwrap();
        }
        stack
    }

    #[test]
    fn a_book_enchants_a_sword_next_to_enchanted_luggage() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let mut box_of_books = item("shulker_box", 1);
        let mut fields = Writer::new();
        fields.varint(1).raw(&enchanted("enchanted_book", &[("minecraft:mending", 1)]).encode_canonical()?);
        box_of_books.components.push(Component { type_id: 52, data: fields.into_inner() });
        {
            let mut actual = fixture.actual.borrow_mut();
            actual.instabuild = false;
            actual.experience.level = 30;
            actual.inventory.set_creative_slot(9, enchanted("iron_sword", &[("minecraft:sharpness", 3)]))?;
            actual.inventory.set_creative_slot(10, enchanted("enchanted_book", &[("minecraft:sharpness", 3), ("minecraft:looting", 2), ("minecraft:smite", 1)]))?;
            actual.inventory.set_creative_slot(11, box_of_books)?;
        }
        let mut menu = AnvilMenu::new(7, &fixture.host()?)?;
        menu.initialize(&mut fixture.host()?)?;
        for slot in [3, 0, 4, 1] {
            fixture.take(&mut menu, slot)?;
        }
        // Sharpness 4 costs 4, looting 2 costs 4 at half price, smite conflicts for 1.
        assert_eq!(menu.phase().level_cost, 9);
        fixture.take(&mut menu, 2)?;
        assert!(menu.carried().same_item_same_components(&{
            let mut sword = enchanted("iron_sword", &[("minecraft:sharpness", 4), ("minecraft:looting", 2)]);
            int_component(&mut sword, 16, 1);
            sword
        })?);
        assert_eq!(fixture.actual.borrow().experience.level, 21);
        assert!(menu.phase().inputs.iter().all(ItemStack::is_empty));
        Ok(())
    }

    #[test]
    fn a_drag_over_several_slots_keeps_every_item() -> Result<()> {
        for (kind, amount, left) in [(0, 3, 1), (4, 1, 7)] {
            let mut fixture = Fixture::new()?;
            fixture.actual.borrow_mut().inventory.set_creative_slot(9, item("dirt", 10))?;
            let mut menu = AnvilMenu::new(7, &fixture.host()?)?;
            menu.initialize(&mut fixture.host()?)?;
            fixture.take(&mut menu, 3)?;
            for (button, slot) in [(kind, -999), (kind + 1, 20), (kind + 1, 0), (kind + 1, 12), (kind + 2, -999)] {
                let drag = ContainerClick { button, kind: ClickType::QuickCraft, ..click(7, menu.state_id(), slot) };
                menu.click(menu.token(), &drag, &mut fixture.host()?)?;
            }
            let actual = fixture.actual.borrow();
            assert_eq!(menu.phase().inputs[0].count, amount);
            assert_eq!([18, 26].map(|slot| actual.inventory.slot(slot).unwrap().count), [amount; 2]);
            assert_eq!(menu.carried().count, left);
        }
        Ok(())
    }

    #[test]
    fn a_name_without_an_owner_refuses_the_rename_only() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let mut dirt = item("dirt", 5);
        let name = mc121_rust::nbt::Tag::Compound(vec![("keybind".into(), mc121_rust::nbt::Tag::String("key.jump".into()))]);
        dirt.components.push(Component { type_id: 6, data: name.encode_network_anonymous()? });
        fixture.actual.borrow_mut().inventory.set_creative_slot(9, dirt)?;
        let mut menu = AnvilMenu::new(7, &fixture.host()?)?;
        menu.initialize(&mut fixture.host()?)?;
        fixture.take(&mut menu, 3)?;
        fixture.take(&mut menu, 0)?;
        let error = menu.set_item_name(menu.token(), &"Earth".into(), &mut fixture.host()?).unwrap_err();
        assert!(is_anvil_refusal(&error));
        assert_eq!(menu.phase().inputs[0].count, 5);
        Ok(())
    }

    /// A survival player with both repair inputs in the anvil. `wears` selects
    /// the outcome of the next draw of the player's stream.
    fn paying(level: i32, wears: bool, name: &str) -> Result<(Fixture, AnvilMenu<NativeAnvilBinding>)> {
        let mut fixture = Fixture::new()?;
        {
            let mut actual = fixture.actual.borrow_mut();
            actual.instabuild = false;
            actual.experience.level = level;
            actual.block = inventory::item_default_block_state(item(name, 1).item_id).unwrap();
            actual.player_random = (0..)
                .map(LegacyRandomSource::new)
                .find(|random| super::wears(&mut random.clone()) == wears)
                .unwrap();
        }
        let mut menu = AnvilMenu::new(7, &fixture.host()?)?;
        menu.initialize(&mut fixture.host()?)?;
        for slot in [3, 0, 4, 1] {
            fixture.take(&mut menu, slot)?;
        }
        Ok((fixture, menu))
    }
    fn level_events(stage: &NativeAnvilStage) -> Vec<i32> {
        stage.events.iter().filter_map(|event| match event {
            NativeAnvilEvent::LevelEvent { event, .. } => Some(*event),
            _ => None,
        }).collect()
    }

    #[test]
    fn a_survival_take_costs_levels_and_one_draw() -> Result<()> {
        let (mut fixture, mut menu) = paying(2, false, "anvil")?;
        assert_eq!(menu.phase().level_cost, 2);
        let mut random = fixture.actual.borrow().player_random.clone();
        fixture.take(&mut menu, 2)?;
        let actual = fixture.actual.borrow();
        assert_eq!(menu.carried().damage_value()?, 76);
        assert_eq!((actual.experience.level, actual.experience.total, actual.experience.progress), (0, 2500, 0.25));
        random.next_f32();
        assert_eq!(actual.player_random.state48(), random.state48());
        assert_eq!((actual.wear, level_events(&actual)), (AnvilWear::Ready, vec![1030]));
        Ok(())
    }

    #[test]
    fn a_result_beyond_the_level_stays_in_the_anvil() -> Result<()> {
        let (mut fixture, mut menu) = paying(1, true, "anvil")?;
        let random = fixture.actual.borrow().player_random.state48();
        fixture.take(&mut menu, 2)?;
        let actual = fixture.actual.borrow();
        assert!(menu.carried().is_empty() && !menu.phase().result_preview.is_empty());
        assert_eq!((actual.experience.level, actual.player_random.state48()), (1, random));
        assert_eq!((actual.wear, level_events(&actual)), (AnvilWear::Ready, vec![]));
        Ok(())
    }

    #[test]
    fn wear_damages_the_anvil_and_destroys_the_last_state() -> Result<()> {
        let state = |name: &str| inventory::item_default_block_state(item(name, 1).item_id).unwrap();
        for (name, wear, block, event) in [
            ("anvil", AnvilWear::Damaged(state("chipped_anvil")), state("chipped_anvil"), 1030),
            ("chipped_anvil", AnvilWear::Damaged(state("damaged_anvil")), state("damaged_anvil"), 1030),
            ("damaged_anvil", AnvilWear::Destroyed, 0, 1029),
        ] {
            let (mut fixture, mut menu) = paying(30, true, name)?;
            fixture.take(&mut menu, 2)?;
            let actual = fixture.actual.borrow();
            assert_eq!((actual.wear, actual.block, level_events(&actual)), (wear, block, vec![event]), "{name}");
        }
        // Without an owner of the block edit the take itself still completes.
        let (mut fixture, mut menu) = paying(30, true, "damaged_anvil")?;
        let before = fixture.actual.borrow().block;
        fixture.actual.borrow_mut().wear = AnvilWear::Unavailable;
        fixture.take(&mut menu, 2)?;
        let actual = fixture.actual.borrow();
        assert_eq!((actual.experience.level, actual.block, level_events(&actual)), (28, before, vec![1030]));
        Ok(())
    }

    #[test]
    fn gameplay_certificate_binds_actual_owner_and_unavailable_profiles_fail() -> Result<()> {
        let actual = MainItemGameplay::new(GameplaySourceScope::NativeFixtureEmptyCriteria);
        let other = MainItemGameplay::new(GameplaySourceScope::NativeFixtureEmptyCriteria);
        let certificate = NativeAnvilGameplayCertificate::new(&actual)?;
        certificate.validate(&actual)?;
        assert!(certificate.validate(&other).is_err());
        assert!(NativeAnvilGameplayCertificate::new(&MainItemGameplay::new(
            GameplaySourceScope::UnknownImported
        ))
        .is_err());
        Ok(())
    }
}
