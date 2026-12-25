// SPDX-License-Identifier: GPL-2.0-only
import com.google.gson.*;
import com.mojang.authlib.GameProfile;
import java.io.File;
import java.lang.reflect.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import jdk.internal.org.objectweb.asm.ClassWriter;
import jdk.internal.org.objectweb.asm.MethodVisitor;
import jdk.internal.org.objectweb.asm.Opcodes;
import jdk.internal.org.objectweb.asm.Type;
import net.minecraft.core.*;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.particles.*;
import net.minecraft.core.registries.*;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.*;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.resources.*;
import net.minecraft.server.*;
import net.minecraft.server.level.*;
import net.minecraft.server.network.ServerGamePacketListenerImpl;
import net.minecraft.server.players.PlayerList;
import net.minecraft.stats.ServerStatsCounter;
import net.minecraft.util.RandomSource;
import net.minecraft.util.profiling.InactiveProfiler;
import net.minecraft.world.Difficulty;
import net.minecraft.world.damagesource.*;
import net.minecraft.world.effect.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.*;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.food.*;
import net.minecraft.world.item.*;
import net.minecraft.world.item.alchemy.Potion;
import net.minecraft.world.item.enchantment.*;
import net.minecraft.world.level.*;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.border.WorldBorder;
import net.minecraft.world.level.dimension.*;
import net.minecraft.world.level.storage.ServerLevelData;

/**
 * Local differential oracle for effects, attributes and potions (issue #56).
 *
 * Runs the UNCHANGED original MobEffect, MobEffectInstance, AttributeInstance, ServerPlayer and
 * ServerEntity classes. The player is a real ServerPlayer built by its own constructor and ticked
 * by its own tick() and doTick(). It reuses the boot code and registries of loot_oracle.
 *
 * Synthetic parts: the Level (stone below y = 64, air above, no other entities), its level data,
 * the server and player list, the connection (records packets) and the spawn position search. The
 * player class is a generated subclass that logs a few calls and then runs the original method.
 * LivingEntity.activeEffects is replaced by a TreeMap ordered by registry id: the original HashMap
 * is ordered by identity hash, which differs from run to run. Both maps fail fast in the same way.
 *
 *   facts OUT              effects, potions, foods, attributes, equipment modifiers
 *   attributes IN OUT      sequences of modifier changes on one AttributeInstance
 *   resistance IN OUT      damage of one source under a resistance amplifier
 *   trace IN OUT           scripted player sessions, state and calls per tick
 */
public class effect_trace_oracle {
  static final Gson GSON = new GsonBuilder().serializeNulls().create();
  static final BlockPos SPAWN = new BlockPos(0, 64, 0);
  static sun.misc.Unsafe unsafe;
  static ServerLevel level;
  static MinecraftServer server;
  static Constructor<?> playerConstructor;
  static Class<?> connectionClass;

  // ---------------------------------------------------------------- scenario state
  static GameRules rules = new GameRules();
  static Difficulty difficulty = Difficulty.NORMAL;
  static long gameTime;
  static ServerPlayer watched;
  static JsonArray events = new JsonArray();
  static final ArrayDeque<JsonArray> calls = new ArrayDeque<>();

  static int bits(float v) { return Float.floatToRawIntBits(v); }
  static String bits(double v) { return Long.toString(Double.doubleToRawLongBits(v)); }
  static String key(Holder<?> h) { return h.unwrapKey().orElseThrow().location().toString(); }
  static int effectId(Holder<MobEffect> h) { return BuiltInRegistries.MOB_EFFECT.getId(h.value()); }
  static int attributeId(Holder<Attribute> h) { return BuiltInRegistries.ATTRIBUTE.getId(h.value()); }

  static JsonArray array(Object... parts) {
    JsonArray e = new JsonArray();
    for (Object p : parts) {
      if (p instanceof JsonElement j) e.add(j);
      else if (p instanceof Number n) e.add(n);
      else if (p instanceof Boolean b) e.add(b);
      else e.add(p.toString());
    }
    return e;
  }

  static JsonArray event(Object... parts) {
    JsonArray e = array(parts);
    events.add(e);
    return e;
  }

  static int flags(MobEffectInstance i) {
    return (i.isAmbient() ? 1 : 0) | (i.isVisible() ? 2 : 0) | (i.showIcon() ? 4 : 0);
  }

  static JsonArray modifier(AttributeModifier m) { return array(m.id(), bits(m.amount()), m.operation().id()); }

  /** Modifiers sorted by operation and id. */
  static JsonArray modifiers(Collection<AttributeModifier> all) {
    JsonArray out = new JsonArray();
    all.stream().sorted(Comparator.comparingInt((AttributeModifier m) -> m.operation().id()).thenComparing(m -> m.id().toString())).forEach(m -> out.add(modifier(m)));
    return out;
  }

  static String particle(ParticleOptions p) { return BuiltInRegistries.PARTICLE_TYPE.getKey(p.getType()).toString(); }

  static JsonArray particles(Collection<ParticleOptions> list) throws Throwable {
    JsonArray out = new JsonArray();
    for (ParticleOptions p : list) out.add(p instanceof ColorParticleOption c ? array(BuiltInRegistries.PARTICLE_TYPE.getId(p.getType()), get(ColorParticleOption.class, "color", c)) : array(BuiltInRegistries.PARTICLE_TYPE.getId(p.getType())));
    return out;
  }

  @SuppressWarnings("unchecked")
  static void packet(Packet<?> p) throws Throwable {
    if (p instanceof ClientboundUpdateMobEffectPacket u) {
      int flags = (u.isEffectAmbient() ? 1 : 0) | (u.isEffectVisible() ? 2 : 0) | (u.effectShowsIcon() ? 4 : 0) | (u.shouldBlend() ? 8 : 0);
      event("send_effect", effectId(u.getEffect()), u.getEffectAmplifier(), u.getEffectDurationTicks(), flags);
    } else if (p instanceof ClientboundRemoveMobEffectPacket r) event("send_remove", effectId(r.effect()));
    else if (p instanceof ClientboundSetHealthPacket h) event("send_health", bits(h.getHealth()), h.getFood(), bits(h.getSaturation()));
    else if (p instanceof ClientboundUpdateAttributesPacket a) {
      TreeMap<Integer, JsonArray> sorted = new TreeMap<>();
      for (ClientboundUpdateAttributesPacket.AttributeSnapshot s : a.getValues()) sorted.put(attributeId(s.attribute()), array(attributeId(s.attribute()), bits(s.base()), modifiers(s.modifiers())));
      JsonArray out = new JsonArray();
      sorted.values().forEach(out::add);
      event("send_attributes", out);
    } else if (p instanceof ClientboundSetEntityDataPacket d) {
      JsonArray out = new JsonArray();
      for (SynchedEntityData.DataValue<?> v : d.packedItems()) {
        Object o = v.value();
        if (o instanceof Float f) out.add(array(v.id(), bits(f)));
        else if (o instanceof List<?> l) out.add(array(v.id(), particles((List<ParticleOptions>) l)));
        else out.add(array(v.id(), o));
      }
      event("send_data", out);
    } else event("send", p.getClass().getSimpleName());
  }

  public static Object hook(String name, Object self, Object[] a) {
    switch (name) {
      case "getBlockState": return block((BlockPos) a[0]);
      case "getFluidState": return block((BlockPos) a[0]).getFluidState();
      case "getBlockEntity": return null;
      case "hasChunk": return Boolean.TRUE;
      case "getChunkForCollisions": return self;
      case "getEntities": return near(a);
      case "getGameRules": return rules;
      case "getGameTime": return gameTime;
      case "getDayTime": return 1000L;
      case "getServer": return server;
      case "getScoreboard": return scoreboard;
      case "players": return new ArrayList<>();
      case "gameEvent": return null;
      case "broadcastEntityEvent": if (a[0] == watched) event("entity_event", ((Byte) a[1]).intValue()); return null;
      case "broadcastDamageEvent": if (a[0] == watched) event("damage_event", key(((DamageSource) a[1]).typeHolder())); return null;
      case "playSeededSound": event("sound", ((Holder<net.minecraft.sounds.SoundEvent>) a[a.length - 5]).value().getLocation()); return null;
      case "adjustSpawnLocation": return a[1];
      case "getChunkSource": return chunks;
      case "isVillage": return Boolean.FALSE;
      case "broadcast", "broadcastAndSend": return null;
      case "tickRateManager": return tickRate;
      case "isDemo": return Boolean.FALSE;
      case "isDedicatedServer": return Boolean.TRUE;
      case "isPvpAllowed": return Boolean.TRUE;
      case "getPlayerList": return playerList;
      case "getPlayerStats": return new ServerStatsCounter(server, new File("missing-stats.json"));
      case "getPlayerAdvancements":
        return new PlayerAdvancements(net.minecraft.util.datafix.DataFixers.getDataFixer(), (PlayerList) playerList, advancements, Path.of("missing-advancements.json"), (ServerPlayer) a[0]);
      case "send": {
        if (watched != null && self == watched.connection) try { packet((Packet<?>) a[0]); } catch (Throwable t) { throw new IllegalStateException(t); }
        return null;
      }
      // Calls logged on the player before the original method runs.
      case "enter onEffectAdded", "enter onEffectUpdated", "enter onEffectRemoved": {
        MobEffectInstance i = (MobEffectInstance) a[0];
        if (self != watched) return null;
        if (name.endsWith("Added")) event("added", effectId(i.getEffect()), i.getAmplifier(), i.getDuration());
        else if (name.endsWith("Updated")) event("updated", effectId(i.getEffect()), i.getAmplifier(), i.getDuration(), a[1]);
        else event("removed", effectId(i.getEffect()));
        return null;
      }
      case "enter heal": if (self == watched) event("heal", bits((Float) a[0])); return null;
      case "enter hurt": calls.push(self == watched ? event("hurt", key(((DamageSource) a[0]).typeHolder()), bits((Float) a[1])) : new JsonArray()); return null;
      case "leave hurt": calls.pop().add((Boolean) a[0]); return null;
      default: return loot_oracle.hook(name, self, a);
    }
  }

  /** Other entities of the level, empty here; melee_enchantment_oracle fills it. */
  static final List<Entity> others = new ArrayList<>();

  @SuppressWarnings("unchecked")
  static List<Entity> near(Object[] a) {
    List<Entity> out = new ArrayList<>();
    for (Entity e : others) if (e != a[0] && e.getBoundingBox().intersects((net.minecraft.world.phys.AABB) a[1]) && ((java.util.function.Predicate<Entity>) a[2]).test(e)) out.add(e);
    return out;
  }

  static BlockState block(BlockPos p) { return (p.getY() < SPAWN.getY() ? Blocks.STONE : Blocks.AIR).defaultBlockState(); }

  // ---------------------------------------------------------------- stub classes
  static Object playerList;
  static Object chunks;
  static ServerScoreboard scoreboard;
  static ServerTickRateManager tickRate;
  static ServerAdvancementManager advancements;

  static Class<?> stub(loot_oracle.Loader loader, String name, String parent, String[][] hooks) {
    ClassWriter cw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    cw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/" + name, null, parent, null);
    for (String[] h : hooks) loot_oracle.hookMethod(cw, h[0], h[1]);
    cw.visitEnd();
    return loader.define("oracle." + name, cw.toByteArray());
  }

  /** An override that calls hook("enter name"), the original method and, for hurt, hook("leave name"). */
  static void logged(ClassWriter cw, String owner, String name, String desc) {
    MethodVisitor mv = cw.visitMethod(Opcodes.ACC_PUBLIC, name, desc, null, null);
    mv.visitCode();
    Type[] args = Type.getArgumentTypes(desc);
    mv.visitLdcInsn("enter " + name);
    mv.visitVarInsn(Opcodes.ALOAD, 0);
    mv.visitLdcInsn(args.length);
    mv.visitTypeInsn(Opcodes.ANEWARRAY, "java/lang/Object");
    for (int i = 0; i < args.length; i++) {
      mv.visitInsn(Opcodes.DUP);
      mv.visitLdcInsn(i);
      mv.visitVarInsn(args[i].getOpcode(Opcodes.ILOAD), i + 1);
      if (args[i].getSort() == Type.FLOAT) mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Float", "valueOf", "(F)Ljava/lang/Float;", false);
      if (args[i].getSort() == Type.BOOLEAN) mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", false);
      mv.visitInsn(Opcodes.AASTORE);
    }
    String hook = "(Ljava/lang/String;Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;";
    mv.visitMethodInsn(Opcodes.INVOKESTATIC, "effect_trace_oracle", "hook", hook, false);
    mv.visitInsn(Opcodes.POP);
    mv.visitVarInsn(Opcodes.ALOAD, 0);
    for (int i = 0; i < args.length; i++) mv.visitVarInsn(args[i].getOpcode(Opcodes.ILOAD), i + 1);
    mv.visitMethodInsn(Opcodes.INVOKESPECIAL, owner, name, desc, false);
    if (Type.getReturnType(desc).getSort() == Type.BOOLEAN) {
      int result = args.length + 1;
      mv.visitVarInsn(Opcodes.ISTORE, result);
      mv.visitLdcInsn("leave " + name);
      mv.visitVarInsn(Opcodes.ALOAD, 0);
      mv.visitInsn(Opcodes.ICONST_1);
      mv.visitTypeInsn(Opcodes.ANEWARRAY, "java/lang/Object");
      mv.visitInsn(Opcodes.DUP);
      mv.visitInsn(Opcodes.ICONST_0);
      mv.visitVarInsn(Opcodes.ILOAD, result);
      mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", false);
      mv.visitInsn(Opcodes.AASTORE);
      mv.visitMethodInsn(Opcodes.INVOKESTATIC, "effect_trace_oracle", "hook", hook, false);
      mv.visitInsn(Opcodes.POP);
      mv.visitVarInsn(Opcodes.ILOAD, result);
      mv.visitInsn(Opcodes.IRETURN);
    } else mv.visitInsn(Opcodes.RETURN);
    mv.visitMaxs(0, 0);
    mv.visitEnd();
  }

  static void makeStubs() throws Throwable {
    unsafe = loot_oracle.unsafe;
    loot_oracle.hookOwner = "effect_trace_oracle";
    loot_oracle.Loader loader = new loot_oracle.Loader(effect_trace_oracle.class.getClassLoader());

    server = (MinecraftServer) unsafe.allocateInstance(stub(loader, "EffectServer", "net/minecraft/server/MinecraftServer", new String[][] {
      {"reloadableRegistries", "()Lnet/minecraft/server/ReloadableServerRegistries$Holder;"},
      {"tickRateManager", "()Lnet/minecraft/server/ServerTickRateManager;"},
      {"isDemo", "()Z"},
      {"isDedicatedServer", "()Z"},
      {"isPvpAllowed", "()Z"},
      {"getPlayerList", "()Lnet/minecraft/server/players/PlayerList;"},
    }));
    playerList = unsafe.allocateInstance(stub(loader, "EffectPlayerList", "net/minecraft/server/players/PlayerList", new String[][] {
      {"getPlayerStats", "(Lnet/minecraft/world/entity/player/Player;)Lnet/minecraft/stats/ServerStatsCounter;"},
      {"getPlayerAdvancements", "(Lnet/minecraft/server/level/ServerPlayer;)Lnet/minecraft/server/PlayerAdvancements;"},
    }));
    chunks = unsafe.allocateInstance(stub(loader, "EffectChunks", "net/minecraft/server/level/ServerChunkCache", new String[][] {
      {"broadcast", "(Lnet/minecraft/world/entity/Entity;Lnet/minecraft/network/protocol/Packet;)V"},
      {"broadcastAndSend", "(Lnet/minecraft/world/entity/Entity;Lnet/minecraft/network/protocol/Packet;)V"},
    }));
    scoreboard = new ServerScoreboard(server);
    tickRate = new ServerTickRateManager(server);
    advancements = new ServerAdvancementManager(loot_oracle.access);

    level = (ServerLevel) unsafe.allocateInstance(stub(loader, "EffectLevel", "net/minecraft/server/level/ServerLevel", new String[][] {
      {"enabledFeatures", "()Lnet/minecraft/world/flag/FeatureFlagSet;"},
      {"getRecipeManager", "()Lnet/minecraft/world/item/crafting/RecipeManager;"},
      {"getServer", "()Lnet/minecraft/server/MinecraftServer;"},
      {"getScoreboard", "()Lnet/minecraft/server/ServerScoreboard;"},
      {"registryAccess", "()Lnet/minecraft/core/RegistryAccess;"},
      {"isLoaded", "(Lnet/minecraft/core/BlockPos;)Z"},
      {"hasChunk", "(II)Z"},
      {"getGameTime", "()J"},
      {"getDayTime", "()J"},
      {"getChunkSource", "()Lnet/minecraft/server/level/ServerChunkCache;"},
      {"isVillage", "(Lnet/minecraft/core/BlockPos;)Z"},
      {"isRaining", "()Z"},
      {"isThundering", "()Z"},
      {"getBiome", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/core/Holder;"},
      {"dimension", "()Lnet/minecraft/resources/ResourceKey;"},
      {"players", "()Ljava/util/List;"},
      {"getBlockState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;"},
      {"getFluidState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/material/FluidState;"},
      {"getBlockEntity", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;"},
      {"getChunkForCollisions", "(II)Lnet/minecraft/world/level/BlockGetter;"},
      {"gameEvent", "(Lnet/minecraft/core/Holder;Lnet/minecraft/world/phys/Vec3;Lnet/minecraft/world/level/gameevent/GameEvent$Context;)V"},
      {"broadcastEntityEvent", "(Lnet/minecraft/world/entity/Entity;B)V"},
      {"broadcastDamageEvent", "(Lnet/minecraft/world/entity/Entity;Lnet/minecraft/world/damagesource/DamageSource;)V"},
      {"playSeededSound", "(Lnet/minecraft/world/entity/player/Player;DDDLnet/minecraft/core/Holder;Lnet/minecraft/sounds/SoundSource;FFJ)V"},
      {"playSeededSound", "(Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/entity/Entity;Lnet/minecraft/core/Holder;Lnet/minecraft/sounds/SoundSource;FFJ)V"},
      {"getGameRules", "()Lnet/minecraft/world/level/GameRules;"},
      {"getEntities", "(Lnet/minecraft/world/level/entity/EntityTypeTest;Lnet/minecraft/world/phys/AABB;Ljava/util/function/Predicate;)Ljava/util/List;"},
      {"getEntities", "(Lnet/minecraft/world/entity/Entity;Lnet/minecraft/world/phys/AABB;Ljava/util/function/Predicate;)Ljava/util/List;"},
    }));
    Object data = Proxy.newProxyInstance(loader, new Class<?>[] {ServerLevelData.class}, (proxy, method, args) -> switch (method.getName()) {
      case "getSpawnPos" -> SPAWN;
      case "getSpawnAngle" -> 0.0F;
      case "getDifficulty" -> difficulty;
      default -> throw new IllegalStateException("unhooked level data " + method);
    });
    put(ServerLevel.class, "server", level, server);
    put(Level.class, "levelData", level, data);
    put(ServerLevel.class, "serverLevelData", level, data);
    put(Level.class, "threadSafeRandom", level, RandomSource.create(5L));
    put(Level.class, "worldBorder", level, new WorldBorder());
    put(Level.class, "damageSources", level, new DamageSources(loot_oracle.access));
    put(Level.class, "profiler", level, (java.util.function.Supplier<?>) () -> InactiveProfiler.INSTANCE);
    put(Level.class, "dimensionTypeRegistration", level, loot_oracle.access.registryOrThrow(Registries.DIMENSION_TYPE).getHolderOrThrow(BuiltinDimensionTypes.OVERWORLD));

    ClassWriter pw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    String parent = "net/minecraft/server/level/ServerPlayer";
    pw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/EffectPlayer", null, parent, null);
    String constructor = "(Lnet/minecraft/server/MinecraftServer;Lnet/minecraft/server/level/ServerLevel;Lcom/mojang/authlib/GameProfile;Lnet/minecraft/server/level/ClientInformation;)V";
    MethodVisitor mv = pw.visitMethod(Opcodes.ACC_PUBLIC, "<init>", constructor, null, null);
    mv.visitCode();
    for (int i = 0; i < 5; i++) mv.visitVarInsn(Opcodes.ALOAD, i);
    mv.visitMethodInsn(Opcodes.INVOKESPECIAL, parent, "<init>", constructor, false);
    mv.visitInsn(Opcodes.RETURN);
    mv.visitMaxs(0, 0);
    mv.visitEnd();
    loot_oracle.hookMethod(pw, "adjustSpawnLocation", "(Lnet/minecraft/server/level/ServerLevel;Lnet/minecraft/core/BlockPos;)Lnet/minecraft/core/BlockPos;");
    logged(pw, parent, "onEffectAdded", "(Lnet/minecraft/world/effect/MobEffectInstance;Lnet/minecraft/world/entity/Entity;)V");
    logged(pw, parent, "onEffectUpdated", "(Lnet/minecraft/world/effect/MobEffectInstance;ZLnet/minecraft/world/entity/Entity;)V");
    logged(pw, parent, "onEffectRemoved", "(Lnet/minecraft/world/effect/MobEffectInstance;)V");
    logged(pw, parent, "heal", "(F)V");
    logged(pw, parent, "hurt", "(Lnet/minecraft/world/damagesource/DamageSource;F)Z");
    pw.visitEnd();
    playerConstructor = loader.define("oracle.EffectPlayer", pw.toByteArray()).getConstructors()[0];
    connectionClass = stub(loader, "EffectConnection", "net/minecraft/server/network/ServerGamePacketListenerImpl", new String[][] {
      {"send", "(Lnet/minecraft/network/protocol/Packet;)V"},
      {"send", "(Lnet/minecraft/network/protocol/Packet;Lnet/minecraft/network/PacketSendListener;)V"},
    });
  }

  static void put(Class<?> owner, String field, Object target, Object value) throws Throwable {
    Field f = owner.getDeclaredField(field);
    long offset = unsafe.objectFieldOffset(f);
    if (f.getType() == int.class) unsafe.putInt(target, offset, (Integer) value);
    else unsafe.putObject(target, offset, value);
  }

  static Object get(Class<?> owner, String field, Object target) throws Throwable {
    Field f = owner.getDeclaredField(field);
    f.setAccessible(true);
    return f.get(target);
  }

  static ServerPlayer makePlayer(String name) throws Throwable {
    put(Level.class, "random", level, RandomSource.create(3L));
    GameProfile profile = new GameProfile(UUID.nameUUIDFromBytes(name.getBytes(StandardCharsets.UTF_8)), name);
    ServerPlayer p = (ServerPlayer) playerConstructor.newInstance(server, level, profile, ClientInformation.createDefault());
    p.connection = (ServerGamePacketListenerImpl) unsafe.allocateInstance(connectionClass);
    p.gameMode.changeGameModeForPlayer(GameType.SURVIVAL);
    put(Entity.class, "random", p, RandomSource.create(9L));
    put(LivingEntity.class, "activeEffects", p, new TreeMap<Holder<MobEffect>, MobEffectInstance>(Comparator.comparingInt(effect_trace_oracle::effectId)));
    put(ServerPlayer.class, "spawnInvulnerableTime", p, 0);
    p.setOnGround(true);
    return p;
  }

  // ---------------------------------------------------------------- traces
  static Holder<MobEffect> effect(JsonObject o) {
    return BuiltInRegistries.MOB_EFFECT.getHolder(ResourceLocation.parse(o.get("effect").getAsString())).orElseThrow();
  }

  static int integer(JsonObject o, String name, int fallback) { return o.has(name) ? o.get(name).getAsInt() : fallback; }

  static DamageSource source(String type, Entity attacker) {
    Holder<DamageType> holder = loot_oracle.access.registryOrThrow(Registries.DAMAGE_TYPE).getHolderOrThrow(ResourceKey.create(Registries.DAMAGE_TYPE, ResourceLocation.parse(type)));
    return attacker == null ? new DamageSource(holder) : new DamageSource(holder, attacker);
  }

  static JsonArray active(ServerPlayer p) throws Throwable {
    JsonArray out = new JsonArray();
    for (MobEffectInstance i : p.getActiveEffects()) {
      JsonArray row = array(effectId(i.getEffect()), i.getAmplifier(), i.getDuration(), flags(i));
      JsonArray hidden = new JsonArray();
      for (MobEffectInstance h = (MobEffectInstance) get(MobEffectInstance.class, "hiddenEffect", i); h != null; h = (MobEffectInstance) get(MobEffectInstance.class, "hiddenEffect", h)) hidden.add(array(h.getAmplifier(), h.getDuration(), flags(h)));
      if (hidden.size() > 0) row.add(hidden);
      out.add(row);
    }
    return out;
  }

  static JsonArray state(ServerPlayer p) {
    FoodData f = p.getFoodData();
    return array(bits(p.getHealth()), bits(p.getAbsorptionAmount()), f.getFoodLevel(), bits(f.getSaturationLevel()), bits(f.getExhaustionLevel()));
  }

  static TreeMap<Integer, String> attributes(ServerPlayer p) {
    TreeMap<Integer, String> out = new TreeMap<>();
    BuiltInRegistries.ATTRIBUTE.holders().forEach(h -> { if (p.getAttributes().hasAttribute(h)) out.put(attributeId(h), bits(p.getAttributeValue(h))); });
    return out;
  }

  /**
   * ServerLevel.tick: tracked data first, then the entity. The connection then runs doTick and puts
   * the player back at the last position its client confirmed, here always the start.
   */
  static void tick(ServerPlayer p, ServerEntity tracker) {
    gameTime++;
    tracker.sendChanges();
    p.setOldPosAndRot();
    p.tickCount++;
    p.tick();
    p.setOldPosAndRot();
    net.minecraft.world.phys.Vec3 confirmed = p.position();
    p.doTick();
    p.absMoveTo(confirmed.x, confirmed.y, confirmed.z, p.getYRot(), p.getXRot());
  }

  static void set(ServerPlayer p, JsonObject o) {
    FoodData f = p.getFoodData();
    if (o.has("health")) p.setHealth(o.get("health").getAsFloat());
    if (o.has("absorption")) p.setAbsorptionAmount(o.get("absorption").getAsFloat());
    if (o.has("food")) f.setFoodLevel(o.get("food").getAsInt());
    if (o.has("saturation")) f.setSaturation(o.get("saturation").getAsFloat());
    if (o.has("exhaustion")) f.setExhaustion(o.get("exhaustion").getAsFloat());
  }

  /** The value a player starts with, or null for an attribute that players do not have. */
  static String playerBase(Holder<Attribute> h) {
    AttributeSupplier supplier = DefaultAttributes.getSupplier(EntityType.PLAYER);
    return supplier.hasAttribute(h) ? bits(supplier.getBaseValue(h)) : null;
  }

  static JsonObject trace(JsonObject sc) throws Throwable {
    rules = new GameRules();
    rules.getRule(GameRules.RULE_NATURAL_REGENERATION).set(sc.has("natural_regeneration") && sc.get("natural_regeneration").getAsBoolean(), null);
    gameTime = 1000L;
    watched = null;
    ServerPlayer p = makePlayer("Traced");
    ServerEntity tracker = new ServerEntity(level, p, EntityType.PLAYER.updateInterval(), EntityType.PLAYER.trackDeltas(), packet -> {});
    // Two silent ticks send the login state and two more flush the start values.
    for (int i = 0; i < 4; i++) {
      if (i == 2) set(p, sc);
      tick(p, tracker);
    }
    set(p, sc);
    p.tickCount = 0;
    put(FoodData.class, "tickTimer", p.getFoodData(), 0);
    watched = p;
    events = new JsonArray();
    JsonObject r = new JsonObject();
    JsonArray before = state(p);
    TreeMap<Integer, String> values = attributes(p);
    BuiltInRegistries.ATTRIBUTE.holders().forEach(h -> {
      if (playerBase(h) != null && !playerBase(h).equals(bits(p.getAttributeValue(h)))) throw new IllegalStateException("start value of " + key(h));
    });
    r.add("start", before);
    JsonArray rows = new JsonArray();
    for (JsonElement e : sc.getAsJsonArray("steps")) {
      JsonObject step = e.getAsJsonObject();
      String op = step.get("op").getAsString();
      int repeat = op.equals("tick") ? integer(step, "n", 1) : 1;
      for (int n = 0; n < repeat; n++) {
        Object result = null;
        switch (op) {
          case "tick" -> tick(p, tracker);
          case "add" -> {
            boolean visible = !step.has("visible") || step.get("visible").getAsBoolean();
            result = p.addEffect(new MobEffectInstance(effect(step), integer(step, "duration", 200), integer(step, "amplifier", 0),
              step.has("ambient") && step.get("ambient").getAsBoolean(), visible, step.has("icon") ? step.get("icon").getAsBoolean() : visible));
          }
          case "instant" -> {
            Entity by = step.has("by_self") && step.get("by_self").getAsBoolean() ? p : null;
            effect(step).value().applyInstantenousEffect(by, by, p, integer(step, "amplifier", 0), step.get("scale").getAsDouble());
          }
          case "remove" -> result = p.removeEffect(effect(step));
          case "clear" -> result = p.removeAllEffects();
          case "set" -> set(p, step);
          case "hurt" -> result = p.hurt(source(step.get("type").getAsString(), null), step.get("amount").getAsFloat());
          case "equip" -> p.setItemSlot(EquipmentSlot.byName(step.get("slot").getAsString()), step.has("item") ? loot_oracle.stack(step.getAsJsonObject("item")) : ItemStack.EMPTY);
          default -> throw new IllegalArgumentException(step.toString());
        }
        JsonObject row = new JsonObject();
        if (result != null) row.addProperty("r", (Boolean) result);
        row.add("a", active(p));
        JsonArray now = state(p);
        if (!now.equals(before)) row.add("s", now);
        before = now;
        TreeMap<Integer, String> current = attributes(p);
        JsonArray changed = new JsonArray();
        for (Map.Entry<Integer, String> v : current.entrySet()) if (!v.getValue().equals(values.get(v.getKey()))) changed.add(array(v.getKey(), v.getValue()));
        if (changed.size() > 0) row.add("v", changed);
        values = current;
        if (events.size() > 0) row.add("l", events);
        events = new JsonArray();
        rows.add(row);
      }
    }
    r.add("rows", rows);
    watched = null;
    return r;
  }

  // ---------------------------------------------------------------- resistance
  static JsonObject resistance(JsonObject in) throws Throwable {
    rules = new GameRules();
    ServerPlayer p = makePlayer("Traced");
    String type = in.get("type").getAsString();
    DamageSource s = source(type, type.equals("minecraft:player_attack") ? makePlayer("Attacker") : null);
    if (in.has("amplifier")) p.addEffect(new MobEffectInstance(MobEffects.DAMAGE_RESISTANCE, 200, in.get("amplifier").getAsInt()));
    float amount = in.get("amount").getAsFloat();
    Method m = LivingEntity.class.getDeclaredMethod("getDamageAfterMagicAbsorb", DamageSource.class, float.class);
    m.setAccessible(true);
    JsonObject r = new JsonObject();
    r.addProperty("damage", bits((Float) m.invoke(p, s, amount)));
    r.addProperty("result", p.hurt(s, amount));
    r.addProperty("health", bits(p.getHealth()));
    r.addProperty("exhaustion", bits(p.getFoodData().getExhaustionLevel()));
    return r;
  }

  // ---------------------------------------------------------------- attribute maths
  static JsonArray attributeSequence(JsonObject in) {
    Holder<Attribute> h = BuiltInRegistries.ATTRIBUTE.getHolder(ResourceLocation.parse(in.get("attribute").getAsString())).orElseThrow();
    AttributeInstance instance = new AttributeInstance(h, ignored -> {});
    JsonArray out = new JsonArray();
    for (JsonElement e : in.getAsJsonArray("steps")) {
      JsonArray step = e.getAsJsonArray();
      String op = step.get(0).getAsString();
      boolean done = true;
      if (op.equals("base")) instance.setBaseValue(Double.longBitsToDouble(Long.parseLong(step.get(1).getAsString())));
      else {
        ResourceLocation id = ResourceLocation.parse(step.get(1).getAsString());
        if (op.equals("remove")) done = instance.removeModifier(id);
        else {
          AttributeModifier m = new AttributeModifier(id, Double.longBitsToDouble(Long.parseLong(step.get(2).getAsString())), AttributeModifier.Operation.BY_ID.apply(step.get(3).getAsInt()));
          try {
            switch (op) {
              case "transient" -> instance.addTransientModifier(m);
              case "permanent" -> instance.addPermanentModifier(m);
              case "replace" -> instance.addOrReplacePermanentModifier(m);
              default -> throw new IllegalStateException(op);
            }
          } catch (IllegalArgumentException duplicate) { done = false; }
        }
      }
      out.add(array(done, bits(instance.getValue())));
    }
    return out;
  }

  // ---------------------------------------------------------------- facts
  static JsonArray instances(Iterable<MobEffectInstance> list) {
    JsonArray out = new JsonArray();
    for (MobEffectInstance i : list) out.add(array(effectId(i.getEffect()), i.getDuration(), i.getAmplifier(), flags(i)));
    return out;
  }

  @SuppressWarnings("unchecked")
  static JsonArray effects() throws Throwable {
    JsonArray out = new JsonArray();
    for (MobEffect e : BuiltInRegistries.MOB_EFFECT) {
      Holder<MobEffect> h = BuiltInRegistries.MOB_EFFECT.wrapAsHolder(e);
      JsonObject o = new JsonObject();
      o.addProperty("id", effectId(h));
      o.addProperty("key", key(h));
      o.addProperty("category", e.getCategory().name().toLowerCase(Locale.ROOT));
      o.addProperty("color", e.getColor());
      o.addProperty("instantaneous", e.isInstantenous());
      o.addProperty("blend", e.getBlendDurationTicks());
      Optional<net.minecraft.sounds.SoundEvent> sound = (Optional<net.minecraft.sounds.SoundEvent>) get(MobEffect.class, "soundOnAdded", e);
      if (sound.isPresent()) o.addProperty("sound", sound.get().getLocation().toString());
      TreeMap<Integer, JsonArray> modifiers = new TreeMap<>();
      e.createModifiers(0, (a, m) -> modifiers.put(attributeId(a), array(attributeId(a), m.id(), bits(m.amount()), m.operation().id())));
      JsonArray list = new JsonArray();
      modifiers.values().forEach(list::add);
      o.add("modifiers", list);
      ParticleOptions plain = new MobEffectInstance(h, 1, 0, false, true).getParticleOptions();
      ParticleOptions ambient = new MobEffectInstance(h, 1, 0, true, true).getParticleOptions();
      o.addProperty("particle", particle(plain));
      o.addProperty("particle_id", BuiltInRegistries.PARTICLE_TYPE.getId(plain.getType()));
      o.add("argb", plain instanceof ColorParticleOption ? array(get(ColorParticleOption.class, "color", plain), get(ColorParticleOption.class, "color", ambient)) : JsonNull.INSTANCE);
      out.add(o);
    }
    return out;
  }

  static JsonArray equipmentRow(String name, Integer level, EquipmentSlot slot, ItemStack stack) {
    JsonArray modifiers = new JsonArray();
    stack.forEachModifier(slot, (a, m) -> modifiers.add(array(attributeId(a), m.id(), bits(m.amount()), m.operation().id())));
    return array(BuiltInRegistries.ITEM.getKey(stack.getItem()), name == null ? JsonNull.INSTANCE : new JsonPrimitive(name), level == null ? 0 : level, slot.getName(), modifiers);
  }

  static JsonArray equipment() {
    JsonArray out = new JsonArray();
    for (String material : new String[] {"diamond", "netherite"}) for (String piece : new String[] {"helmet", "chestplate", "leggings", "boots"}) {
      ItemStack s = new ItemStack(BuiltInRegistries.ITEM.get(ResourceLocation.withDefaultNamespace(material + "_" + piece)));
      out.add(equipmentRow(null, null, ((Equipable) s.getItem()).getEquipmentSlot(), s));
    }
    out.add(equipmentRow(null, null, EquipmentSlot.HEAD, new ItemStack(Items.TURTLE_HELMET)));
    out.add(equipmentRow(null, null, EquipmentSlot.MAINHAND, new ItemStack(Items.DIAMOND_SWORD)));
    // An item in a slot it does not belong to gives nothing.
    out.add(equipmentRow(null, null, EquipmentSlot.OFFHAND, new ItemStack(Items.DIAMOND_SWORD)));
    out.add(equipmentRow(null, null, EquipmentSlot.MAINHAND, new ItemStack(Items.DIAMOND_HELMET)));
    Item[] carriers = {Items.DIAMOND_PICKAXE, Items.DIAMOND_SWORD, Items.DIAMOND_HELMET, Items.DIAMOND_CHESTPLATE, Items.DIAMOND_LEGGINGS, Items.DIAMOND_BOOTS};
    Registry<Enchantment> registry = loot_oracle.access.registryOrThrow(Registries.ENCHANTMENT);
    registry.holders().sorted(Comparator.comparing(effect_trace_oracle::key)).forEach(h -> {
      Enchantment e = h.value();
      if (e.getEffects(EnchantmentEffectComponents.ATTRIBUTES).isEmpty()) return;
      for (Item item : carriers) {
        EquipmentSlot slot = item instanceof Equipable q ? q.getEquipmentSlot() : EquipmentSlot.MAINHAND;
        if (!e.canEnchant(new ItemStack(item)) || !e.matchingSlot(slot)) continue;
        for (int n = e.getMinLevel(); n <= e.getMaxLevel(); n++) {
          ItemStack s = new ItemStack(item);
          s.enchant(h, n);
          out.add(equipmentRow(key(h), n, slot, s));
        }
      }
    });
    return out;
  }

  static JsonObject facts() throws Throwable {
    JsonObject r = new JsonObject();
    r.add("effects", effects());
    JsonArray potions = new JsonArray();
    for (Potion p : BuiltInRegistries.POTION) potions.add(array(BuiltInRegistries.POTION.getId(p), BuiltInRegistries.POTION.getKey(p), instances(p.getEffects())));
    r.add("potions", potions);
    JsonArray foods = new JsonArray();
    for (Item i : BuiltInRegistries.ITEM) {
      FoodProperties f = i.components().get(DataComponents.FOOD);
      if (f == null) continue;
      JsonObject o = new JsonObject();
      o.addProperty("item", BuiltInRegistries.ITEM.getKey(i).toString());
      o.addProperty("nutrition", f.nutrition());
      o.addProperty("saturation", bits(f.saturation()));
      o.addProperty("always", f.canAlwaysEat());
      o.addProperty("ticks", f.eatDurationTicks());
      o.add("converts_to", f.usingConvertsTo().map(s -> (JsonElement) array(BuiltInRegistries.ITEM.getKey(s.getItem()), s.getCount())).orElse(JsonNull.INSTANCE));
      JsonArray effects = new JsonArray();
      for (FoodProperties.PossibleEffect e : f.effects()) effects.add(array(effectId(e.effect().getEffect()), e.effect().getDuration(), e.effect().getAmplifier(), flags(e.effect()), bits(e.probability())));
      o.add("effects", effects);
      foods.add(o);
    }
    r.add("foods", foods);
    JsonArray attributes = new JsonArray();
    BuiltInRegistries.ATTRIBUTE.holders().forEach(h -> {
      JsonObject o = new JsonObject();
      o.addProperty("id", attributeId(h));
      o.addProperty("key", key(h));
      o.addProperty("default", bits(h.value().getDefaultValue()));
      RangedAttribute range = (RangedAttribute) h.value();
      o.addProperty("min", bits(range.getMinValue()));
      o.addProperty("max", bits(range.getMaxValue()));
      o.addProperty("synced", h.value().isClientSyncable());
      o.addProperty("player_base", playerBase(h));
      attributes.add(o);
    });
    r.add("attributes", attributes);
    r.add("equipment", equipment());
    return r;
  }

  interface Runner { JsonElement run(JsonObject in) throws Throwable; }

  static void each(String in, String out, Runner runner) throws Throwable {
    JsonArray results = new JsonArray();
    for (JsonElement e : JsonParser.parseString(Files.readString(Path.of(in))).getAsJsonArray()) {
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
      case "attributes" -> each(a[1], a[2], effect_trace_oracle::attributeSequence);
      case "resistance" -> each(a[1], a[2], effect_trace_oracle::resistance);
      case "trace" -> each(a[1], a[2], effect_trace_oracle::trace);
      default -> throw new IllegalArgumentException(a[0]);
    }
  }
}
