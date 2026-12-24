import com.google.gson.*;
import java.lang.reflect.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import java.util.function.Predicate;
import jdk.internal.org.objectweb.asm.*;
import net.minecraft.core.*;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.*;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.*;
import net.minecraft.resources.*;
import net.minecraft.server.level.*;
import net.minecraft.server.network.ServerGamePacketListenerImpl;
import net.minecraft.stats.*;
import net.minecraft.tags.FluidTags;
import net.minecraft.util.RandomSource;
import net.minecraft.util.valueproviders.IntProvider;
import net.minecraft.world.effect.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.*;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.entity.player.*;
import net.minecraft.world.food.FoodData;
import net.minecraft.world.item.*;
import net.minecraft.world.item.component.Tool;
import net.minecraft.world.level.*;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.*;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.phys.*;

/**
 * Local differential oracle for survival block breaking (issue #35).
 *
 * Drives the UNCHANGED original ServerPlayerGameMode, Block, ItemStack and Player classes over a
 * scripted player and a synthetic Level that records every call it receives.  It reuses the boot
 * code and registries of loot_oracle.  Synthetic parts: the Level (block map, recorded effects),
 * the player's fields (allocated without its constructor) and its connection.
 *
 *   facts OUT              per-block hardness, drop tool, loot table, experience and overrides
 *   speeds OUT             destroy speed and progress of every block for a list of tools
 *   modifiers IN OUT       destroy speed under effects, attributes, water and air
 *   durability IN OUT      ItemStack.hurtAndBreak with its random draws
 *   trace IN OUT           scripted digging sessions, every observable effect in order
 */
public class block_break_oracle {
  static final Gson GSON = new GsonBuilder().serializeNulls().create();
  static sun.misc.Unsafe unsafe;
  static ServerLevel level;
  static Class<?> playerClass;
  static Class<?> connectionClass;

  // ---------------------------------------------------------------- scenario state
  static Map<BlockPos, BlockState> blocks = new HashMap<>();
  static Set<BlockPos> protectedBlocks = new HashSet<>();
  static List<Entity> spawned = new ArrayList<>();
  static JsonArray events = new JsonArray();
  /** Slot bytes of every input stack, in the order the scenario names them. */
  static JsonArray stacks = new JsonArray();
  static GameRules rules = new GameRules();
  static net.minecraft.world.RandomSequences sequences = new net.minecraft.world.RandomSequences(0L);

  static JsonArray at(BlockPos p) {
    JsonArray a = new JsonArray();
    a.add(p.getX()); a.add(p.getY()); a.add(p.getZ());
    return a;
  }

  static JsonArray exact(double... values) {
    JsonArray a = new JsonArray();
    for (double v : values) a.add(Long.toString(Double.doubleToRawLongBits(v)));
    return a;
  }

  static void event(Object... parts) {
    JsonArray e = new JsonArray();
    for (Object p : parts) {
      if (p instanceof JsonElement j) e.add(j);
      else if (p instanceof Number n) e.add(n);
      else if (p instanceof Boolean b) e.add(b);
      else e.add(p.toString());
    }
    events.add(e);
  }

  public static Object hook(String name, Object self, Object[] a) {
    switch (name) {
      case "getBlockState": return blocks.getOrDefault((BlockPos) a[0], Blocks.AIR.defaultBlockState());
      case "getFluidState": return blocks.getOrDefault((BlockPos) a[0], Blocks.AIR.defaultBlockState()).getFluidState();
      case "getBlockEntity": return null;
      case "hasChunk": return Boolean.TRUE;
      case "setBlock": {
        BlockPos p = ((BlockPos) a[0]).immutable();
        BlockState s = (BlockState) a[1];
        if (blocks.getOrDefault(p, Blocks.AIR.defaultBlockState()) == s) return Boolean.FALSE;
        blocks.put(p, s);
        event("set_block", at(p), Block.getId(s), (Integer) a[2]);
        return Boolean.TRUE;
      }
      case "destroyBlockProgress": event("progress", (Integer) a[0], at((BlockPos) a[1]), (Integer) a[2]); return null;
      case "mayInteract": return !protectedBlocks.contains((BlockPos) a[1]);
      case "sendBlockUpdated": event("block_updated", at((BlockPos) a[0])); return null;
      case "addFreshEntity": {
        Entity e = (Entity) a[0];
        spawned.add(e);
        if (e instanceof ItemEntity i) {
          Vec3 m = i.getDeltaMovement();
          event("item", loot_oracle.wire(i.getItem()), exact(e.getX(), e.getY(), e.getZ()), exact(m.x, m.y, m.z), pickupDelay(i));
        } else if (e instanceof ExperienceOrb o) event("orb", o.getValue(), exact(e.getX(), e.getY(), e.getZ()));
        else event("entity", BuiltInRegistries.ENTITY_TYPE.getKey(e.getType()), exact(e.getX(), e.getY(), e.getZ()));
        return Boolean.TRUE;
      }
      case "levelEvent": event("level_event", a[0] != null, (Integer) a[1], at((BlockPos) a[2]), (Integer) a[3]); return null;
      case "gameEvent": event("game_event", ((Holder<?>) a[0]).unwrapKey().orElseThrow().location(), exact(((Vec3) a[1]).x, ((Vec3) a[1]).y, ((Vec3) a[1]).z)); return null;
      case "broadcastEntityEvent": event("entity_event", ((Byte) a[1]).intValue()); return null;
      case "playSeededSound": event("sound", ((Holder<net.minecraft.sounds.SoundEvent>) a[4]).value().getLocation(), exact((Double) a[1], (Double) a[2], (Double) a[3])); return null;
      case "getGameRules": return rules;
      case "getRandomSequence": return sequences.get((ResourceLocation) a[0]);
      case "getEntities": {
        List<Entity> out = new ArrayList<>();
        EntityTypeTest<Entity, Entity> test = (EntityTypeTest<Entity, Entity>) a[0];
        for (Entity e : spawned) {
          Entity cast = test.tryCast(e);
          if (cast != null && cast.getBoundingBox().intersects((AABB) a[1]) && ((Predicate<Entity>) a[2]).test(cast)) out.add(cast);
        }
        return out;
      }
      case "awardStat": {
        Stat<?> s = (Stat<?>) a[0];
        event("stat", BuiltInRegistries.STAT_TYPE.getKey(s.getType()), statValue(s), (Integer) a[1]);
        return null;
      }
      case "send": {
        Packet<?> p = (Packet<?>) a[0];
        if (p instanceof ClientboundBlockUpdatePacket u) event("send_block", at(u.getPos()), Block.getId(u.getBlockState()));
        else event("send", p.getClass().getSimpleName());
        return null;
      }
      default: return loot_oracle.hook(name, self, a);
    }
  }

  @SuppressWarnings({"unchecked", "rawtypes"})
  static ResourceLocation statValue(Stat<?> s) {
    return ((Registry) s.getType().getRegistry()).getKey(s.getValue());
  }

  static int pickupDelay(ItemEntity i) {
    try {
      Field f = ItemEntity.class.getDeclaredField("pickupDelay");
      f.setAccessible(true);
      return f.getInt(i);
    } catch (ReflectiveOperationException e) { throw new IllegalStateException(e); }
  }

  // ---------------------------------------------------------------- stub classes
  static void makeStubs() throws Throwable {
    unsafe = loot_oracle.unsafe;
    loot_oracle.hookOwner = "block_break_oracle";
    loot_oracle.Loader loader = new loot_oracle.Loader(block_break_oracle.class.getClassLoader());
    ClassWriter cw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    cw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/BreakLevel", null, "net/minecraft/server/level/ServerLevel", null);
    String[][] hooks = {
      {"enabledFeatures", "()Lnet/minecraft/world/flag/FeatureFlagSet;"},
      {"getRecipeManager", "()Lnet/minecraft/world/item/crafting/RecipeManager;"},
      {"getServer", "()Lnet/minecraft/server/MinecraftServer;"},
      {"registryAccess", "()Lnet/minecraft/core/RegistryAccess;"},
      {"isLoaded", "(Lnet/minecraft/core/BlockPos;)Z"},
      {"hasChunk", "(II)Z"},
      {"getGameTime", "()J"},
      {"getDayTime", "()J"},
      {"isRaining", "()Z"},
      {"isThundering", "()Z"},
      {"getBiome", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/core/Holder;"},
      {"canSeeSky", "(Lnet/minecraft/core/BlockPos;)Z"},
      {"dimension", "()Lnet/minecraft/resources/ResourceKey;"},
      {"getBlockState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;"},
      {"getFluidState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/material/FluidState;"},
      {"getBlockEntity", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;"},
      {"setBlock", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;II)Z"},
      {"destroyBlockProgress", "(ILnet/minecraft/core/BlockPos;I)V"},
      {"mayInteract", "(Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/core/BlockPos;)Z"},
      {"sendBlockUpdated", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/block/state/BlockState;I)V"},
      {"addFreshEntity", "(Lnet/minecraft/world/entity/Entity;)Z"},
      {"levelEvent", "(Lnet/minecraft/world/entity/player/Player;ILnet/minecraft/core/BlockPos;I)V"},
      {"gameEvent", "(Lnet/minecraft/core/Holder;Lnet/minecraft/world/phys/Vec3;Lnet/minecraft/world/level/gameevent/GameEvent$Context;)V"},
      {"broadcastEntityEvent", "(Lnet/minecraft/world/entity/Entity;B)V"},
      {"playSeededSound", "(Lnet/minecraft/world/entity/player/Player;DDDLnet/minecraft/core/Holder;Lnet/minecraft/sounds/SoundSource;FFJ)V"},
      {"getGameRules", "()Lnet/minecraft/world/level/GameRules;"},
      {"getRandomSequence", "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/util/RandomSource;"},
      {"getEntities", "(Lnet/minecraft/world/level/entity/EntityTypeTest;Lnet/minecraft/world/phys/AABB;Ljava/util/function/Predicate;)Ljava/util/List;"},
    };
    for (String[] h : hooks) loot_oracle.hookMethod(cw, h[0], h[1]);
    cw.visitEnd();
    level = (ServerLevel) unsafe.allocateInstance(loader.define("oracle.BreakLevel", cw.toByteArray()));
    put(Level.class, "threadSafeRandom", level, RandomSource.create(5L));

    ClassWriter pw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    pw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/BreakPlayer", null, "net/minecraft/server/level/ServerPlayer", null);
    loot_oracle.hookMethod(pw, "awardStat", "(Lnet/minecraft/stats/Stat;I)V");
    pw.visitEnd();
    playerClass = loader.define("oracle.BreakPlayer", pw.toByteArray());

    ClassWriter nw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    nw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/BreakConnection", null, "net/minecraft/server/network/ServerGamePacketListenerImpl", null);
    loot_oracle.hookMethod(nw, "send", "(Lnet/minecraft/network/protocol/Packet;)V");
    nw.visitEnd();
    connectionClass = loader.define("oracle.BreakConnection", nw.toByteArray());
  }

  static void put(Class<?> owner, String field, Object target, Object value) throws Throwable {
    Field f = owner.getDeclaredField(field);
    long offset = unsafe.objectFieldOffset(f);
    if (f.getType() == boolean.class) unsafe.putBoolean(target, offset, (Boolean) value);
    else if (f.getType() == int.class) unsafe.putInt(target, offset, (Integer) value);
    else if (f.getType() == float.class) unsafe.putFloat(target, offset, (Float) value);
    else unsafe.putObject(target, offset, value);
  }

  /** Entity IDs decide which experience orbs merge, so every scenario starts from the same one. */
  static java.util.concurrent.atomic.AtomicInteger entityCounter() throws Throwable {
    Field f = Entity.class.getDeclaredField("ENTITY_COUNTER");
    f.setAccessible(true);
    return (java.util.concurrent.atomic.AtomicInteger) f.get(null);
  }

  static void random(long seed) throws Throwable {
    put(Level.class, "random", level, RandomSource.create(seed));
  }

  static ServerPlayer makePlayer() throws Throwable {
    ServerPlayer p = (ServerPlayer) unsafe.allocateInstance(playerClass);
    put(Entity.class, "level", p, level);
    put(Entity.class, "id", p, 7);
    put(Entity.class, "random", p, RandomSource.create(9L));
    put(Entity.class, "fluidOnEyes", p, new HashSet<>());
    put(Entity.class, "eyeHeight", p, 1.62F);
    put(Entity.class, "onGround", p, true);
    put(LivingEntity.class, "attributes", p, new AttributeMap(DefaultAttributes.getSupplier(EntityType.PLAYER)));
    put(LivingEntity.class, "activeEffects", p, new HashMap<>());
    put(LivingEntity.class, "lastHandItemStacks", p, NonNullList.withSize(2, ItemStack.EMPTY));
    put(LivingEntity.class, "lastArmorItemStacks", p, NonNullList.withSize(4, ItemStack.EMPTY));
    put(LivingEntity.class, "lastBodyItemStack", p, ItemStack.EMPTY);
    put(LivingEntity.class, "activeLocationDependentEnchantments", p, new it.unimi.dsi.fastutil.objects.Reference2ObjectArrayMap<>());
    put(Player.class, "inventory", p, new Inventory(p));
    put(Player.class, "foodData", p, new FoodData());
    put(Player.class, "abilities", p, new Abilities());
    move(p, new Vec3(0.5, 64.0, 0.5));
    p.connection = (ServerGamePacketListenerImpl) unsafe.allocateInstance(connectionClass);
    put(ServerPlayer.class, "gameMode", p, new ServerPlayerGameMode(p));
    return p;
  }

  static void move(ServerPlayer p, Vec3 to) throws Throwable {
    put(Entity.class, "position", p, to);
    put(Entity.class, "blockPosition", p, BlockPos.containing(to));
    put(Entity.class, "bb", p, new AABB(to.x - 0.3, to.y, to.z - 0.3, to.x + 0.3, to.y + 1.8, to.z + 0.3));
  }

  static void mode(ServerPlayer p, String name) throws Throwable {
    Method m = ServerPlayerGameMode.class.getDeclaredMethod("setGameModeForPlayer", GameType.class, GameType.class);
    m.setAccessible(true);
    m.invoke(p.gameMode, GameType.byName(name), null);
    // ServerPlayer.updatePlayerAttributes: the creative reach modifiers.
    Method u = ServerPlayer.class.getDeclaredMethod("updatePlayerAttributes");
    u.setAccessible(true);
    u.invoke(p);
  }

  /** The attribute half of LivingEntity.detectEquipmentUpdates (no packets). */
  @SuppressWarnings("unchecked")
  static void equipment(ServerPlayer p) throws Throwable {
    Method collect = LivingEntity.class.getDeclaredMethod("collectEquipmentChanges");
    collect.setAccessible(true);
    Map<EquipmentSlot, ItemStack> changes = (Map<EquipmentSlot, ItemStack>) collect.invoke(p);
    if (changes == null) return;
    for (Map.Entry<EquipmentSlot, ItemStack> e : changes.entrySet()) {
      String setter = e.getKey().getType() == EquipmentSlot.Type.HAND ? "setLastHandItem" : "setLastArmorItem";
      Method set = LivingEntity.class.getDeclaredMethod(setter, EquipmentSlot.class, ItemStack.class);
      set.setAccessible(true);
      set.invoke(p, e.getKey(), e.getValue().copy());
    }
  }

  // ---------------------------------------------------------------- scenario input
  static BlockPos pos(JsonElement e) {
    JsonArray a = e.getAsJsonArray();
    return new BlockPos(a.get(0).getAsInt(), a.get(1).getAsInt(), a.get(2).getAsInt());
  }

  static BlockState state(JsonElement e) {
    if (e.isJsonPrimitive() && e.getAsJsonPrimitive().isString()) return BuiltInRegistries.BLOCK.get(ResourceLocation.parse(e.getAsString())).defaultBlockState();
    return loot_oracle.blockState(e.getAsJsonObject());
  }

  static ItemStack stack(JsonElement e) {
    ItemStack s = loot_oracle.stack(e.getAsJsonObject());
    stacks.add(loot_oracle.wire(s));
    return s;
  }

  static void effects(ServerPlayer p, JsonObject o) throws Throwable {
    HashMap<Holder<MobEffect>, MobEffectInstance> map = new HashMap<>();
    for (Map.Entry<String, JsonElement> e : o.entrySet()) {
      Holder<MobEffect> h = BuiltInRegistries.MOB_EFFECT.getHolder(ResourceLocation.parse(e.getKey())).orElseThrow();
      map.put(h, new MobEffectInstance(h, 100000, e.getValue().getAsInt()));
    }
    put(LivingEntity.class, "activeEffects", p, map);
  }

  static void apply(ServerPlayer p, JsonObject o) throws Throwable {
    if (o.has("position")) {
      JsonArray a = o.getAsJsonArray("position");
      move(p, new Vec3(a.get(0).getAsDouble(), a.get(1).getAsDouble(), a.get(2).getAsDouble()));
    }
    if (o.has("on_ground")) put(Entity.class, "onGround", p, o.get("on_ground").getAsBoolean());
    if (o.has("eyes_in_water")) {
      HashSet<Object> fluids = new HashSet<>();
      if (o.get("eyes_in_water").getAsBoolean()) fluids.add(FluidTags.WATER);
      put(Entity.class, "fluidOnEyes", p, fluids);
    }
    if (o.has("effects")) effects(p, o.getAsJsonObject("effects"));
    if (o.has("selected")) p.getInventory().selected = o.get("selected").getAsInt();
    if (o.has("items")) for (Map.Entry<String, JsonElement> e : o.getAsJsonObject("items").entrySet()) p.getInventory().setItem(Integer.parseInt(e.getKey()), stack(e.getValue()));
    if (o.has("mode")) mode(p, o.get("mode").getAsString());
    if (o.has("blocks")) for (JsonElement e : o.getAsJsonArray("blocks")) blocks.put(pos(e.getAsJsonArray().get(0)), state(e.getAsJsonArray().get(1)));
    if (o.has("protected")) for (JsonElement e : o.getAsJsonArray("protected")) protectedBlocks.add(pos(e));
    if (o.has("do_tile_drops")) rules.getRule(GameRules.RULE_DOBLOCKDROPS).set(o.get("do_tile_drops").getAsBoolean(), null);
  }

  // ---------------------------------------------------------------- traces
  static JsonObject trace(JsonObject sc) throws Throwable {
    blocks = new HashMap<>();
    protectedBlocks = new HashSet<>();
    spawned = new ArrayList<>();
    events = new JsonArray();
    rules = new GameRules();
    sequences = new net.minecraft.world.RandomSequences(sc.has("world_seed") ? sc.get("world_seed").getAsLong() : 0L);
    random(sc.get("seed").getAsLong());
    entityCounter().set(100);
    ServerPlayer p = makePlayer();
    mode(p, sc.has("mode") ? sc.get("mode").getAsString() : "survival");
    apply(p, sc);
    equipment(p);
    JsonArray steps = new JsonArray();
    for (JsonElement e : sc.getAsJsonArray("steps")) {
      JsonObject step = e.getAsJsonObject();
      events = new JsonArray();
      switch (step.get("op").getAsString()) {
        case "tick" -> {
          for (int i = 0; i < (step.has("n") ? step.get("n").getAsInt() : 1); i++) {
            p.gameMode.tick();
            equipment(p);
          }
        }
        case "start" -> dig(p, step, ServerboundPlayerActionPacket.Action.START_DESTROY_BLOCK);
        case "stop" -> dig(p, step, ServerboundPlayerActionPacket.Action.STOP_DESTROY_BLOCK);
        case "abort" -> dig(p, step, ServerboundPlayerActionPacket.Action.ABORT_DESTROY_BLOCK);
        case "player" -> apply(p, step);
        default -> throw new IllegalArgumentException(step.toString());
      }
      steps.add(events);
    }
    JsonObject r = new JsonObject();
    r.addProperty("name", sc.get("name").getAsString());
    r.add("steps", steps);
    JsonArray hotbar = new JsonArray();
    for (int i = 0; i < 9; i++) hotbar.add(loot_oracle.wire(p.getInventory().getItem(i)));
    r.add("hotbar", hotbar);
    r.addProperty("exhaustion_bits", Float.floatToRawIntBits(p.getFoodData().getExhaustionLevel()));
    r.addProperty("random_next", Long.toString(level.random.nextLong()));
    JsonObject saved = new JsonObject();
    net.minecraft.nbt.CompoundTag tag = sequences.save(new net.minecraft.nbt.CompoundTag(), loot_oracle.access).getCompound("sequences");
    for (String k : new TreeSet<>(tag.getAllKeys())) {
      long[] v = tag.getCompound(k).getLongArray("source");
      saved.addProperty(k, v[0] + "," + v[1]);
    }
    r.add("sequences", saved);
    r.add("stacks", stacks);
    return r;
  }

  static void dig(ServerPlayer p, JsonObject step, ServerboundPlayerActionPacket.Action action) {
    p.gameMode.handleBlockBreakAction(pos(step.get("pos")), action, Direction.UP, 320, 1);
  }

  // ---------------------------------------------------------------- facts
  static String override(Class<?> c, String name, Class<?>... args) throws Throwable {
    for (Class<?> k = c; k != null; k = k.getSuperclass()) {
      try {
        k.getDeclaredMethod(name, args);
        return k == Block.class || k == BlockBehaviour.class ? null : k.getSimpleName();
      } catch (NoSuchMethodException ignored) {}
    }
    throw new IllegalStateException(c + " " + name);
  }

  static JsonObject facts() throws Throwable {
    JsonArray out = new JsonArray();
    Field experience = DropExperienceBlock.class.getDeclaredField("xpRange");
    experience.setAccessible(true);
    for (Block b : BuiltInRegistries.BLOCK) {
      JsonObject o = new JsonObject();
      o.addProperty("name", BuiltInRegistries.BLOCK.getKey(b).toString());
      BlockState first = b.defaultBlockState();
      float hardness = first.getDestroySpeed(level, BlockPos.ZERO);
      for (BlockState s : b.getStateDefinition().getPossibleStates()) {
        if (s.getDestroySpeed(level, BlockPos.ZERO) != hardness || s.requiresCorrectToolForDrops() != first.requiresCorrectToolForDrops() || s.isAir() != first.isAir()) throw new IllegalStateException("state-dependent " + b);
      }
      o.addProperty("hardness", hardness);
      if (first.requiresCorrectToolForDrops()) o.addProperty("requires_tool", true);
      if (first.isAir()) o.addProperty("air", true);
      ResourceKey<net.minecraft.world.level.storage.loot.LootTable> table = b.getLootTable();
      if (table != net.minecraft.world.level.storage.loot.BuiltInLootTables.EMPTY) {
        if (!table.location().toString().equals(BuiltInRegistries.BLOCK.getKey(b).withPrefix("blocks/").toString())) o.addProperty("loot_table", table.location().toString());
      } else o.add("loot_table", JsonNull.INSTANCE);
      if (b instanceof DropExperienceBlock) {
        IntProvider range = (IntProvider) experience.get(b);
        JsonArray xp = new JsonArray();
        xp.add(range.getMinValue()); xp.add(range.getMaxValue());
        o.add("experience", xp);
      }
      if (b instanceof GameMasterBlock) o.addProperty("game_master", true);
      if (b instanceof EntityBlock) o.addProperty("block_entity", true);
      JsonObject overrides = new JsonObject();
      Object[][] methods = {
        {"playerWillDestroy", Level.class, BlockPos.class, BlockState.class, Player.class},
        {"destroy", LevelAccessor.class, BlockPos.class, BlockState.class},
        {"playerDestroy", Level.class, Player.class, BlockPos.class, BlockState.class, net.minecraft.world.level.block.entity.BlockEntity.class, ItemStack.class},
        {"spawnAfterBreak", BlockState.class, ServerLevel.class, BlockPos.class, ItemStack.class, boolean.class},
        {"getDrops", BlockState.class, net.minecraft.world.level.storage.loot.LootParams.Builder.class},
        {"getDestroyProgress", BlockState.class, Player.class, BlockGetter.class, BlockPos.class},
        {"attack", BlockState.class, Level.class, BlockPos.class, Player.class},
        {"spawnDestroyParticles", Level.class, Player.class, BlockPos.class, BlockState.class},
      };
      for (Object[] m : methods) {
        String owner = override(b.getClass(), (String) m[0], Arrays.stream(m).skip(1).toArray(Class<?>[]::new));
        if (owner != null && !owner.equals("DropExperienceBlock")) overrides.addProperty((String) m[0], owner);
      }
      if (overrides.size() > 0) o.add("overrides", overrides);
      out.add(o);
    }
    JsonObject items = new JsonObject();
    for (Item i : BuiltInRegistries.ITEM) {
      JsonObject o = new JsonObject();
      Tool tool = i.components().get(DataComponents.TOOL);
      if (tool != null) o.add("tool", Tool.CODEC.encodeStart(loot_oracle.jsonOps, tool).getOrThrow());
      for (String m : new String[] {"canAttackBlock", "mineBlock"}) {
        Class<?>[] args = m.equals("mineBlock")
          ? new Class<?>[] {ItemStack.class, Level.class, BlockState.class, BlockPos.class, LivingEntity.class}
          : new Class<?>[] {BlockState.class, Level.class, BlockPos.class, Player.class};
        for (Class<?> k = i.getClass(); k != Item.class; k = k.getSuperclass()) {
          try { k.getDeclaredMethod(m, args); o.addProperty(m, k.getSimpleName()); break; } catch (NoSuchMethodException ignored) {}
        }
      }
      if (o.size() > 0) items.add(BuiltInRegistries.ITEM.getKey(i).toString(), o);
    }
    JsonObject r = new JsonObject();
    r.add("blocks", out);
    r.add("items", items);
    r.addProperty("item_entity_height_bits", Float.floatToRawIntBits(EntityType.ITEM.getHeight()));
    return r;
  }

  // ---------------------------------------------------------------- speeds
  /** Every block with every item that has a Tool component, plus a bare hand. */
  static JsonArray speeds() throws Throwable {
    JsonArray out = new JsonArray();
    List<Item> tools = new ArrayList<>();
    tools.add(Items.AIR);
    for (Item i : BuiltInRegistries.ITEM) if (i.components().has(DataComponents.TOOL)) tools.add(i);
    ServerPlayer p = makePlayer();
    mode(p, "survival");
    for (Item tool : tools) {
      p.getInventory().setItem(0, tool == Items.AIR ? ItemStack.EMPTY : new ItemStack(tool));
      java.security.MessageDigest digest = java.security.MessageDigest.getInstance("SHA-1");
      int correct = 0;
      int instant = 0;
      for (Block b : BuiltInRegistries.BLOCK) {
        BlockState s = b.defaultBlockState();
        blocks = new HashMap<>(Map.of(BlockPos.ZERO, s));
        float progress = s.getDestroyProgress(p, level, BlockPos.ZERO);
        boolean drops = p.hasCorrectToolForDrops(s);
        if (drops) correct++;
        if (progress >= 1.0F) instant++;
        digest.update((BuiltInRegistries.BLOCK.getKey(b) + " " + Float.floatToRawIntBits(p.getDestroySpeed(s)) + " " + Float.floatToRawIntBits(progress) + " " + drops + "\n").getBytes(StandardCharsets.UTF_8));
      }
      JsonObject o = new JsonObject();
      o.addProperty("item", BuiltInRegistries.ITEM.getKey(tool).toString());
      o.addProperty("sha1", loot_oracle.hex(digest.digest()));
      o.addProperty("correct", correct);
      o.addProperty("instant", instant);
      out.add(o);
    }
    return out;
  }

  static JsonObject modifiers(JsonObject sc) throws Throwable {
    blocks = new HashMap<>();
    ServerPlayer p = makePlayer();
    mode(p, "survival");
    apply(p, sc);
    equipment(p);
    BlockState s = state(sc.get("block"));
    blocks.put(BlockPos.ZERO, s);
    JsonObject r = new JsonObject();
    r.addProperty("speed_bits", Float.floatToRawIntBits(p.getDestroySpeed(s)));
    r.addProperty("progress_bits", Float.floatToRawIntBits(s.getDestroyProgress(p, level, BlockPos.ZERO)));
    r.addProperty("correct", p.hasCorrectToolForDrops(s));
    r.add("stacks", stacks);
    return r;
  }

  static JsonObject durability(JsonObject sc) throws Throwable {
    random(sc.get("seed").getAsLong());
    ItemStack s = stack(sc.get("stack"));
    boolean[] broke = {false};
    int uses = sc.has("uses") ? sc.get("uses").getAsInt() : 1;
    JsonArray damage = new JsonArray();
    for (int i = 0; i < uses; i++) {
      s.hurtAndBreak(sc.get("amount").getAsInt(), level, null, item -> broke[0] = true);
      damage.add(s.isEmpty() ? -1 : s.getDamageValue());
    }
    JsonObject r = new JsonObject();
    r.add("damage", damage);
    r.addProperty("stack", loot_oracle.wire(s));
    r.add("stacks", stacks);
    r.addProperty("broke", broke[0]);
    r.addProperty("random_next", Long.toString(level.random.nextLong()));
    return r;
  }

  interface Runner { JsonObject run(JsonObject in) throws Throwable; }

  static void each(String in, String out, Runner runner) throws Throwable {
    JsonArray results = new JsonArray();
    for (JsonElement e : JsonParser.parseString(Files.readString(Path.of(in))).getAsJsonArray()) {
      stacks = new JsonArray();
      try { results.add(runner.run(e.getAsJsonObject())); } catch (Throwable t) {
        throw new IllegalStateException("scenario " + e, t instanceof InvocationTargetException i ? i.getCause() : t);
      }
    }
    Files.writeString(Path.of(out), GSON.toJson(results));
    System.out.println(results.size() + " results");
  }

  public static void main(String[] a) throws Throwable {
    loot_oracle.boot();
    makeStubs();
    switch (a[0]) {
      case "facts" -> Files.writeString(Path.of(a[1]), GSON.toJson(facts()));
      case "speeds" -> Files.writeString(Path.of(a[1]), GSON.toJson(speeds()));
      case "modifiers" -> each(a[1], a[2], block_break_oracle::modifiers);
      case "durability" -> each(a[1], a[2], block_break_oracle::durability);
      case "trace" -> each(a[1], a[2], block_break_oracle::trace);
      default -> throw new IllegalArgumentException(a[0]);
    }
  }
}
