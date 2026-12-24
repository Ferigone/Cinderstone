import com.google.gson.*;
import com.mojang.serialization.*;
import io.netty.buffer.*;
import java.io.*;
import java.lang.reflect.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import java.util.concurrent.*;
import jdk.internal.org.objectweb.asm.*;
import jdk.internal.org.objectweb.asm.Type;
import net.minecraft.*;
import net.minecraft.commands.Commands;
import net.minecraft.core.*;
import net.minecraft.core.registries.*;
import net.minecraft.nbt.*;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.resources.*;
import net.minecraft.tags.TagKey;
import net.minecraft.server.*;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.packs.*;
import net.minecraft.server.packs.repository.*;
import net.minecraft.server.packs.resources.*;
import net.minecraft.util.RandomSource;
import net.minecraft.world.scores.Objective;
import net.minecraft.world.scores.ScoreHolder;
import net.minecraft.world.scores.criteria.ObjectiveCriteria;
import net.minecraft.world.damagesource.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.*;
import net.minecraft.world.item.enchantment.*;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.level.storage.loot.*;
import net.minecraft.world.level.storage.loot.parameters.*;
import net.minecraft.world.phys.Vec3;

/**
 * Local differential oracle for the Cinderstone loot port.
 *
 * Runs the UNCHANGED original Minecraft Java 1.21 loot classes (from the pinned server jar
 * remapped with the official mappings, kept outside Git) over scenarios that describe a
 * synthetic Level, loot context parameters and an RNG seed.  The only synthetic parts are the
 * Level (a generated subclass whose queries are answered from the scenario) and entity state
 * that has no loot semantics of its own.
 */
public class loot_oracle {
  static final Gson GSON = new GsonBuilder().serializeNulls().create();
  static ReloadableServerResources res;
  static RegistryAccess access;
  static HolderGetter.Provider lookup;
  static RegistryOps<JsonElement> jsonOps;
  static RegistryOps<Tag> nbtOps;
  static ServerLevel level;
  static sun.misc.Unsafe unsafe;
  static JsonObject scenarioLevel = new JsonObject();

  // ---------------------------------------------------------------- bootstrap
  @SuppressWarnings("unchecked")
  static void boot() throws Throwable {
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    PackRepository repo = ServerPacksSource.createVanillaTrustedRepository();
    repo.reload();
    List<PackResources> packs = repo.getAvailablePacks().stream().filter(p -> p.getId().equals("vanilla")).map(Pack::open).toList();
    MultiPackResourceManager rm = new MultiPackResourceManager(PackType.SERVER_DATA, packs);
    LayeredRegistryAccess<RegistryLayer> layered = RegistryLayer.createRegistryAccess();
    Method m = WorldLoader.class.getDeclaredMethod("loadAndReplaceLayer", ResourceManager.class, LayeredRegistryAccess.class, RegistryLayer.class, List.class);
    m.setAccessible(true);
    layered = (LayeredRegistryAccess<RegistryLayer>) m.invoke(null, rm, layered, RegistryLayer.WORLDGEN, RegistryDataLoader.WORLDGEN_REGISTRIES);
    Executor ex = Runnable::run;
    res = ReloadableServerResources.loadResources(rm, layered, FeatureFlags.VANILLA_SET, Commands.CommandSelection.DEDICATED, 4, ex, ex).get();
    res.updateRegistryTags();
    access = res.fullRegistries().get();
    lookup = res.fullRegistries().lookup();
    jsonOps = RegistryOps.create(JsonOps.INSTANCE, access);
    nbtOps = RegistryOps.create(NbtOps.INSTANCE, access);
    Field f = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
    f.setAccessible(true);
    unsafe = (sun.misc.Unsafe) f.get(null);
    stubServer = makeServer();
    level = makeLevel();
  }

  // ---------------------------------------------------------------- stub level
  static class Loader extends ClassLoader {
    Loader(ClassLoader parent) { super(parent); }
    Class<?> define(String name, byte[] b) { return defineClass(name, b, 0, b.length); }
  }

  /** The class whose static hook(name, self, args) the generated methods call. */
  static String hookOwner = "loot_oracle";

  static void hookMethod(ClassWriter cw, String name, String desc) {
    MethodVisitor mv = cw.visitMethod(Opcodes.ACC_PUBLIC, name, desc, null, null);
    mv.visitCode();
    Type[] args = Type.getArgumentTypes(desc);
    mv.visitLdcInsn(name);
    mv.visitVarInsn(Opcodes.ALOAD, 0);
    mv.visitLdcInsn(args.length);
    mv.visitTypeInsn(Opcodes.ANEWARRAY, "java/lang/Object");
    int slot = 1;
    for (int i = 0; i < args.length; i++) {
      mv.visitInsn(Opcodes.DUP);
      mv.visitLdcInsn(i);
      mv.visitVarInsn(args[i].getOpcode(Opcodes.ILOAD), slot);
      slot += args[i].getSize();
      switch (args[i].getSort()) {
        case Type.BOOLEAN -> mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", false);
        case Type.INT -> mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", false);
        case Type.BYTE -> mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Byte", "valueOf", "(B)Ljava/lang/Byte;", false);
        case Type.LONG -> mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", false);
        case Type.FLOAT -> mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Float", "valueOf", "(F)Ljava/lang/Float;", false);
        case Type.DOUBLE -> mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Double", "valueOf", "(D)Ljava/lang/Double;", false);
        default -> {}
      }
      mv.visitInsn(Opcodes.AASTORE);
    }
    mv.visitMethodInsn(Opcodes.INVOKESTATIC, hookOwner, "hook", "(Ljava/lang/String;Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;", false);
    Type ret = Type.getReturnType(desc);
    switch (ret.getSort()) {
      case Type.VOID -> { mv.visitInsn(Opcodes.POP); mv.visitInsn(Opcodes.RETURN); }
      case Type.BOOLEAN -> { mv.visitTypeInsn(Opcodes.CHECKCAST, "java/lang/Boolean"); mv.visitMethodInsn(Opcodes.INVOKEVIRTUAL, "java/lang/Boolean", "booleanValue", "()Z", false); mv.visitInsn(Opcodes.IRETURN); }
      case Type.INT -> { mv.visitTypeInsn(Opcodes.CHECKCAST, "java/lang/Integer"); mv.visitMethodInsn(Opcodes.INVOKEVIRTUAL, "java/lang/Integer", "intValue", "()I", false); mv.visitInsn(Opcodes.IRETURN); }
      case Type.LONG -> { mv.visitTypeInsn(Opcodes.CHECKCAST, "java/lang/Long"); mv.visitMethodInsn(Opcodes.INVOKEVIRTUAL, "java/lang/Long", "longValue", "()J", false); mv.visitInsn(Opcodes.LRETURN); }
      default -> { mv.visitTypeInsn(Opcodes.CHECKCAST, ret.getInternalName()); mv.visitInsn(Opcodes.ARETURN); }
    }
    mv.visitMaxs(0, 0);
    mv.visitEnd();
  }

  static Object stubServer;

  static Object makeServer() throws Throwable {
    ClassWriter cw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    cw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/StubServer", null, "net/minecraft/server/MinecraftServer", null);
    hookMethod(cw, "reloadableRegistries", "()Lnet/minecraft/server/ReloadableServerRegistries$Holder;");
    cw.visitEnd();
    Class<?> c = new Loader(loot_oracle.class.getClassLoader()).define("oracle.StubServer", cw.toByteArray());
    return unsafe.allocateInstance(c);
  }

  static JsonObject scenarioBlockEntity = null;

  /** A BlockEntity whose implicit components come from the scenario. */
  static Object makeBlockEntity() throws Throwable {
    ClassWriter cw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    cw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/StubBlockEntity", null, "net/minecraft/world/level/block/entity/BlockEntity", null);
    hookMethod(cw, "collectImplicitComponents", "(Lnet/minecraft/core/component/DataComponentMap$Builder;)V");
    cw.visitEnd();
    Class<?> c = new Loader(loot_oracle.class.getClassLoader()).define("oracle.StubBlockEntity", cw.toByteArray());
    Object be = unsafe.allocateInstance(c);
    Field f = net.minecraft.world.level.block.entity.BlockEntity.class.getDeclaredField("components");
    f.setAccessible(true);
    f.set(be, net.minecraft.core.component.DataComponentMap.EMPTY);
    return be;
  }

  static ServerLevel makeLevel() throws Throwable {
    ClassWriter cw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    cw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/StubLevel", null, "net/minecraft/server/level/ServerLevel", null);
    String[][] hooks = {
      {"enabledFeatures", "()Lnet/minecraft/world/flag/FeatureFlagSet;"},
      {"getRecipeManager", "()Lnet/minecraft/world/item/crafting/RecipeManager;"},
      {"getServer", "()Lnet/minecraft/server/MinecraftServer;"},
      {"registryAccess", "()Lnet/minecraft/core/RegistryAccess;"},
      {"getBlockState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;"},
      {"isLoaded", "(Lnet/minecraft/core/BlockPos;)Z"},
      {"getGameTime", "()J"},
      {"getDayTime", "()J"},
      {"isRaining", "()Z"},
      {"isThundering", "()Z"},
      {"getBiome", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/core/Holder;"},
      {"canSeeSky", "(Lnet/minecraft/core/BlockPos;)Z"},
      {"dimension", "()Lnet/minecraft/resources/ResourceKey;"},
    };
    for (String[] h : hooks) hookMethod(cw, h[0], h[1]);
    cw.visitEnd();
    Class<?> c = new Loader(loot_oracle.class.getClassLoader()).define("oracle.StubLevel", cw.toByteArray());
    ServerLevel l = (ServerLevel) unsafe.allocateInstance(c);
    Field random = net.minecraft.world.level.Level.class.getField("random");
    unsafe.putObject(l, unsafe.objectFieldOffset(random), RandomSource.create(1L));
    return l;
  }

  public static Object hook(String name, Object self, Object[] a) {
    switch (name) {
      case "enabledFeatures": return FeatureFlags.VANILLA_SET;
      case "getRecipeManager": return res.getRecipeManager();
      case "collectImplicitComponents": {
        net.minecraft.core.component.DataComponentMap.Builder b = (net.minecraft.core.component.DataComponentMap.Builder) a[0];
        if (scenarioBlockEntity.has("custom_name")) b.set(net.minecraft.core.component.DataComponents.CUSTOM_NAME, net.minecraft.network.chat.Component.literal(scenarioBlockEntity.get("custom_name").getAsString()));
        if (scenarioBlockEntity.has("lock")) b.set(net.minecraft.core.component.DataComponents.LOCK, new net.minecraft.world.LockCode(scenarioBlockEntity.get("lock").getAsString()));
        return null;
      }
      case "getFunctions": return timerFunctions;
      case "get": {
        // ServerFunctionManager.get(id): remember the call; no function exists.
        if (a.length == 1 && a[0] instanceof ResourceLocation rl) { timerFired.add("function " + rl); return java.util.Optional.empty(); }
        throw new IllegalStateException("unhooked get");
      }
      case "getTag": {
        if (a.length == 1 && a[0] instanceof ResourceLocation rl) { timerFired.add("function_tag " + rl); return new ArrayList<>(); }
        throw new IllegalStateException("unhooked getTag");
      }
      case "send": {
        // StubConnection.send: record the frame against the player that owns the connection.
        String owner = bossConnections.get(self);
        if (owner != null && a.length == 1) bossSent.add(new String[] {owner, frame((net.minecraft.network.protocol.Packet<?>) a[0])});
        return null;
      }
      case "getUUID": return bossUuids.get(self);
      case "hashCode": return bossIds.get(self);
      case "equals": return self == a[0];
      case "getServer": return stubServer;
      case "getPlayerList": return scorePlayers;
      case "broadcastAll": { if (a.length == 1) scoreBroadcasts.add((net.minecraft.network.protocol.Packet<?>) a[0]); return null; }
      case "getPlayers": return new ArrayList<>();
      case "reloadableRegistries": return res.fullRegistries();
      case "registryAccess": return access;
      case "isLoaded": return Boolean.TRUE;
      case "getGameTime": return scenarioLevel.has("game_time") ? scenarioLevel.get("game_time").getAsLong() : 0L;
      case "getDayTime": return scenarioLevel.has("day_time") ? scenarioLevel.get("day_time").getAsLong() : 0L;
      case "isRaining": return scenarioLevel.has("raining") && scenarioLevel.get("raining").getAsBoolean();
      case "isThundering": return scenarioLevel.has("thundering") && scenarioLevel.get("thundering").getAsBoolean();
      case "canSeeSky": return scenarioLevel.has("can_see_sky") && scenarioLevel.get("can_see_sky").getAsBoolean();
      case "dimension": return net.minecraft.world.level.Level.OVERWORLD;
      case "getBlockState": {
        BlockPos p = (BlockPos) a[0];
        if (scenarioLevel.has("blocks")) {
          for (JsonElement e : scenarioLevel.getAsJsonArray("blocks")) {
            JsonObject o = e.getAsJsonObject();
            JsonArray pos = o.getAsJsonArray("pos");
            if (pos.get(0).getAsInt() == p.getX() && pos.get(1).getAsInt() == p.getY() && pos.get(2).getAsInt() == p.getZ()) return blockState(o.getAsJsonObject("state"));
          }
        }
        return net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
      }
      case "getBiome": {
        String biome = scenarioLevel.has("biome") ? scenarioLevel.get("biome").getAsString() : "minecraft:plains";
        return access.registryOrThrow(Registries.BIOME).getHolderOrThrow(ResourceKey.create(Registries.BIOME, ResourceLocation.parse(biome)));
      }
      default: throw new IllegalStateException("unhooked " + name);
    }
  }


  // ---------------------------------------------------------------- timer queue
  static Object timerServer;
  static Object timerFunctions;
  static final List<String> timerFired = new ArrayList<>();

  static void makeTimerStubs() throws Throwable {
    if (timerServer != null) return;
    Loader loader = new Loader(loot_oracle.class.getClassLoader());
    ClassWriter fw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    fw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/StubFunctions", null, "net/minecraft/server/ServerFunctionManager", null);
    hookMethod(fw, "get", "(Lnet/minecraft/resources/ResourceLocation;)Ljava/util/Optional;");
    hookMethod(fw, "getTag", "(Lnet/minecraft/resources/ResourceLocation;)Ljava/util/Collection;");
    fw.visitEnd();
    timerFunctions = unsafe.allocateInstance(loader.define("oracle.StubFunctions", fw.toByteArray()));
    ClassWriter sw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    sw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/TimerServer", null, "net/minecraft/server/MinecraftServer", null);
    hookMethod(sw, "getFunctions", "()Lnet/minecraft/server/ServerFunctionManager;");
    sw.visitEnd();
    timerServer = unsafe.allocateInstance(loader.define("oracle.TimerServer", sw.toByteArray()));
  }

  // ---------------------------------------------------------------- boss bars
  static final java.util.IdentityHashMap<Object, String> bossConnections = new java.util.IdentityHashMap<>();
  static final java.util.IdentityHashMap<Object, java.util.UUID> bossUuids = new java.util.IdentityHashMap<>();
  // Entity.hashCode() is the entity id, which a server hands out in increasing order: the stub
  // players get 1, 2, 3, ... in the order they are first mentioned in a scenario.
  static final java.util.IdentityHashMap<Object, Integer> bossIds = new java.util.IdentityHashMap<>();
  static int nextBossId = 1;
  static final List<String[]> bossSent = new ArrayList<>();
  static Class<?> stubConnectionClass;
  static Class<?> stubPlayerClass;

  /** A ServerPlayer with a UUID whose connection records what it is sent. */
  static Object makeBossPlayer(String name, java.util.UUID uuid) throws Throwable {
    if (stubConnectionClass == null) {
      Loader loader = new Loader(loot_oracle.class.getClassLoader());
      ClassWriter cw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
      cw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/StubConnection", null, "net/minecraft/server/network/ServerGamePacketListenerImpl", null);
      hookMethod(cw, "send", "(Lnet/minecraft/network/protocol/Packet;)V");
      cw.visitEnd();
      stubConnectionClass = loader.define("oracle.StubConnection", cw.toByteArray());
      ClassWriter pw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
      pw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/StubPlayer", null, "net/minecraft/server/level/ServerPlayer", null);
      hookMethod(pw, "getUUID", "()Ljava/util/UUID;");
      hookMethod(pw, "hashCode", "()I");
      hookMethod(pw, "equals", "(Ljava/lang/Object;)Z");
      pw.visitEnd();
      stubPlayerClass = loader.define("oracle.StubPlayer", pw.toByteArray());
    }
    Object connection = unsafe.allocateInstance(stubConnectionClass);
    Object player = unsafe.allocateInstance(stubPlayerClass);
    Field field = net.minecraft.server.level.ServerPlayer.class.getDeclaredField("connection");
    field.setAccessible(true);
    field.set(player, connection);
    bossConnections.put(connection, name);
    bossUuids.put(player, uuid);
    bossIds.put(player, nextBossId++);
    return player;
  }

  static JsonObject bossState(net.minecraft.server.bossevents.CustomBossEvent e) {
    JsonObject d = new JsonObject();
    d.addProperty("uuid", e.getId().toString());
    d.addProperty("name", gson(e.getName()));
    d.addProperty("progress_bits", Float.floatToRawIntBits(e.getProgress()));
    d.addProperty("value", e.getValue());
    d.addProperty("max", e.getMax());
    d.addProperty("color", e.getColor().getName());
    d.addProperty("overlay", e.getOverlay().getName());
    d.addProperty("darken", e.shouldDarkenScreen());
    d.addProperty("music", e.shouldPlayBossMusic());
    d.addProperty("fog", e.shouldCreateWorldFog());
    d.addProperty("visible", e.isVisible());
    return d;
  }

  // ---------------------------------------------------------------- scoreboard
  static Object scorePlayers;
  static final List<net.minecraft.network.protocol.Packet<?>> scoreBroadcasts = new ArrayList<>();

  static net.minecraft.server.ServerScoreboard makeScoreboard() throws Throwable {
    Loader loader = new Loader(loot_oracle.class.getClassLoader());
    if (scorePlayers == null) {
      ClassWriter pw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
      pw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/ScorePlayers", null, "net/minecraft/server/players/PlayerList", null);
      hookMethod(pw, "broadcastAll", "(Lnet/minecraft/network/protocol/Packet;)V");
      hookMethod(pw, "getPlayers", "()Ljava/util/List;");
      pw.visitEnd();
      scorePlayers = unsafe.allocateInstance(loader.define("oracle.ScorePlayers", pw.toByteArray()));
    }
    ClassWriter cw = new ClassWriter(ClassWriter.COMPUTE_MAXS);
    cw.visit(Opcodes.V21, Opcodes.ACC_PUBLIC, "oracle/ScoreServer", null, "net/minecraft/server/MinecraftServer", null);
    hookMethod(cw, "getPlayerList", "()Lnet/minecraft/server/players/PlayerList;");
    cw.visitEnd();
    Class<?> c = new Loader(loot_oracle.class.getClassLoader()).define("oracle.ScoreServer", cw.toByteArray());
    Object server = unsafe.allocateInstance(c);
    return new net.minecraft.server.ServerScoreboard((net.minecraft.server.MinecraftServer) server);
  }

  static String frame(net.minecraft.network.protocol.Packet<?> packet) {
    @SuppressWarnings("unchecked")
    net.minecraft.network.ProtocolInfo<net.minecraft.network.protocol.game.ClientGamePacketListener> info =
        net.minecraft.network.protocol.game.GameProtocols.CLIENTBOUND_TEMPLATE.bind(net.minecraft.network.RegistryFriendlyByteBuf.decorator(access));
    ByteBuf buffer = Unpooled.buffer();
    @SuppressWarnings({"unchecked", "rawtypes"})
    net.minecraft.network.codec.StreamCodec<ByteBuf, net.minecraft.network.protocol.Packet<? super net.minecraft.network.protocol.game.ClientGamePacketListener>> codec = (net.minecraft.network.codec.StreamCodec) info.codec();
    codec.encode(buffer, (net.minecraft.network.protocol.Packet) packet);
    byte[] bytes = new byte[buffer.readableBytes()];
    buffer.readBytes(bytes);
    return hex(bytes);
  }

  static ScoreHolder scoreHolder(JsonObject step) {
    String name = step.get("holder").getAsString();
    net.minecraft.network.chat.Component display = step.has("holder_display") ? parseComponent(step.get("holder_display")) : null;
    return new ScoreHolder() {
      public String getScoreboardName() { return name; }
      public net.minecraft.network.chat.Component getDisplayName() { return display; }
    };
  }

  static net.minecraft.network.chat.Component parseComponent(JsonElement e) {
    return net.minecraft.network.chat.ComponentSerialization.CODEC.parse(jsonOps, e).getOrThrow(m -> new IllegalArgumentException(m));
  }

  static net.minecraft.network.chat.numbers.NumberFormat parseFormat(JsonElement e) {
    if (e == null || e.isJsonNull()) return null;
    return net.minecraft.network.chat.numbers.NumberFormatTypes.CODEC.parse(jsonOps, e).getOrThrow(m -> new IllegalArgumentException(m));
  }

  static String gson(net.minecraft.network.chat.Component c) {
    return net.minecraft.network.chat.Component.Serializer.toJson(c, access);
  }

  static String formatHex(net.minecraft.network.chat.numbers.NumberFormat f) throws IOException {
    if (f == null) return null;
    return tagHex(net.minecraft.network.chat.numbers.NumberFormatTypes.CODEC.encodeStart(nbtOps, f).getOrThrow(m -> new IllegalStateException(m)));
  }

  static JsonObject dumpScoreboard(net.minecraft.server.ServerScoreboard sb) throws Exception {
    JsonObject d = new JsonObject();
    JsonArray objectives = new JsonArray();
    for (Objective o : sb.getObjectives()) {
      JsonObject j = new JsonObject();
      j.addProperty("name", o.getName());
      j.addProperty("criteria", o.getCriteria().getName());
      j.addProperty("display", gson(o.getDisplayName()));
      j.addProperty("render", o.getRenderType().getId());
      j.addProperty("auto", o.displayAutoUpdate());
      j.addProperty("format", formatHex(o.numberFormat()));
      objectives.add(j);
    }
    d.add("objectives", objectives);
    JsonObject slots = new JsonObject();
    for (net.minecraft.world.scores.DisplaySlot slot : net.minecraft.world.scores.DisplaySlot.values()) {
      Objective o = sb.getDisplayObjective(slot);
      if (o != null) slots.addProperty(slot.getSerializedName(), o.getName());
    }
    d.add("slots", slots);
    JsonArray scores = new JsonArray();
    for (Objective o : sb.getObjectives()) {
      for (net.minecraft.world.scores.PlayerScoreEntry e : sb.listPlayerScores(o)) {
        JsonObject j = new JsonObject();
        j.addProperty("objective", o.getName());
        j.addProperty("owner", e.owner());
        j.addProperty("value", e.value());
        j.addProperty("display", e.display() == null ? null : gson(e.display()));
        j.addProperty("format", formatHex(e.numberFormatOverride()));
        j.addProperty("locked", sb.getPlayerScoreInfo(ScoreHolder.forNameOnly(e.owner()), o).isLocked());
        scores.add(j);
      }
    }
    d.add("scores", scores);
    JsonArray tracked = new JsonArray();
    for (ScoreHolder h : sb.getTrackedPlayers()) tracked.add(h.getScoreboardName());
    d.add("tracked", tracked);
    JsonArray teams = new JsonArray();
    for (net.minecraft.world.scores.PlayerTeam t : sb.getPlayerTeams()) {
      JsonObject j = new JsonObject();
      j.addProperty("name", t.getName());
      j.addProperty("display", gson(t.getDisplayName()));
      j.addProperty("prefix", gson(t.getPlayerPrefix()));
      j.addProperty("suffix", gson(t.getPlayerSuffix()));
      j.addProperty("color", t.getColor().getName());
      j.addProperty("friendly", t.isAllowFriendlyFire());
      j.addProperty("invisibles", t.canSeeFriendlyInvisibles());
      j.addProperty("nametag", t.getNameTagVisibility().name);
      j.addProperty("death", t.getDeathMessageVisibility().name);
      j.addProperty("collision", t.getCollisionRule().name);
      JsonArray players = new JsonArray();
      for (String p : t.getPlayers()) players.add(p);
      j.add("players", players);
      teams.add(j);
    }
    d.add("teams", teams);
    return d;
  }

  static JsonObject scoreboardStep(net.minecraft.server.ServerScoreboard sb, JsonObject step, java.util.Map<String, Objective> unused) throws Throwable {
    JsonObject r = new JsonObject();
    String op = step.get("op").getAsString();
    switch (op) {
      case "objective_add": {
        ObjectiveCriteria criteria = ObjectiveCriteria.byName(step.get("criteria").getAsString()).orElseThrow();
        sb.addObjective(step.get("name").getAsString(), criteria, parseComponent(step.get("display")),
            ObjectiveCriteria.RenderType.byId(step.get("render").getAsString()), step.get("auto").getAsBoolean(), parseFormat(step.get("format")));
        break;
      }
      case "objective_remove": sb.removeObjective(sb.getObjective(step.get("name").getAsString())); break;
      case "objective_set": {
        Objective o = sb.getObjective(step.get("name").getAsString());
        if (step.has("display")) o.setDisplayName(parseComponent(step.get("display")));
        if (step.has("render")) o.setRenderType(ObjectiveCriteria.RenderType.byId(step.get("render").getAsString()));
        if (step.has("auto")) o.setDisplayAutoUpdate(step.get("auto").getAsBoolean());
        if (step.has("format")) o.setNumberFormat(parseFormat(step.get("format")));
        break;
      }
      case "display": {
        net.minecraft.world.scores.DisplaySlot slot = net.minecraft.world.scores.DisplaySlot.CODEC.byName(step.get("slot").getAsString());
        Objective o = step.get("objective").isJsonNull() ? null : sb.getObjective(step.get("objective").getAsString());
        sb.setDisplayObjective(slot, o);
        break;
      }
      case "score_set": case "score_add": case "score_reset": case "score_lock": case "score_unlock": case "score_display": case "score_format": case "score_get": {
        Objective o = sb.getObjective(step.get("objective").getAsString());
        net.minecraft.world.scores.ScoreAccess access2 = sb.getOrCreatePlayerScore(scoreHolder(step), o, step.has("force") && step.get("force").getAsBoolean());
        switch (op) {
          case "score_set": access2.set(step.get("value").getAsInt()); break;
          case "score_add": r.addProperty("ret", access2.add(step.get("value").getAsInt())); break;
          case "score_reset": access2.reset(); break;
          case "score_lock": access2.lock(); break;
          case "score_unlock": access2.unlock(); break;
          case "score_display": access2.display(step.get("display").isJsonNull() ? null : parseComponent(step.get("display"))); break;
          case "score_format": access2.numberFormatOverride(parseFormat(step.get("format"))); break;
          default: r.addProperty("ret", access2.get());
        }
        break;
      }
      case "score_remove": sb.resetSinglePlayerScore(scoreHolder(step), sb.getObjective(step.get("objective").getAsString())); break;
      case "score_remove_all": sb.resetAllPlayerScores(scoreHolder(step)); break;
      case "team_add": sb.addPlayerTeam(step.get("name").getAsString()); break;
      case "team_remove": sb.removePlayerTeam(sb.getPlayerTeam(step.get("name").getAsString())); break;
      case "team_set": {
        net.minecraft.world.scores.PlayerTeam t = sb.getPlayerTeam(step.get("name").getAsString());
        JsonElement v = step.get("value");
        switch (step.get("field").getAsString()) {
          case "display": t.setDisplayName(parseComponent(v)); break;
          case "prefix": t.setPlayerPrefix(v.isJsonNull() ? null : parseComponent(v)); break;
          case "suffix": t.setPlayerSuffix(v.isJsonNull() ? null : parseComponent(v)); break;
          case "color": t.setColor(net.minecraft.ChatFormatting.getByName(v.getAsString())); break;
          case "friendly": t.setAllowFriendlyFire(v.getAsBoolean()); break;
          case "invisibles": t.setSeeFriendlyInvisibles(v.getAsBoolean()); break;
          case "nametag": t.setNameTagVisibility(net.minecraft.world.scores.Team.Visibility.byName(v.getAsString())); break;
          case "death": t.setDeathMessageVisibility(net.minecraft.world.scores.Team.Visibility.byName(v.getAsString())); break;
          case "collision": t.setCollisionRule(net.minecraft.world.scores.Team.CollisionRule.byName(v.getAsString())); break;
          case "options": t.unpackOptions(v.getAsInt()); break;
          default: throw new IllegalArgumentException(step.get("field").getAsString());
        }
        break;
      }
      case "team_join": r.addProperty("ret", sb.addPlayerToTeam(step.get("player").getAsString(), sb.getPlayerTeam(step.get("team").getAsString()))); break;
      case "team_leave": r.addProperty("ret", sb.removePlayerFromTeam(step.get("player").getAsString())); break;
      case "team_leave_from": sb.removePlayerFromTeam(step.get("player").getAsString(), sb.getPlayerTeam(step.get("team").getAsString())); break;
      case "track": sb.startTrackingObjective(sb.getObjective(step.get("objective").getAsString())); break;
      case "untrack": sb.stopTrackingObjective(sb.getObjective(step.get("objective").getAsString())); break;
      case "start_packets": case "stop_packets": {
        Objective o = sb.getObjective(step.get("objective").getAsString());
        JsonArray frames = new JsonArray();
        for (net.minecraft.network.protocol.Packet<?> p : (op.equals("start_packets") ? sb.getStartTrackingPackets(o) : sb.getStopTrackingPackets(o))) frames.add(frame(p));
        r.add("packets", frames);
        break;
      }
      case "save": r.addProperty("data", tagHex(new net.minecraft.world.scores.ScoreboardSaveData(sb).save(new CompoundTag(), access))); break;
      case "dump": r.add("dump", dumpScoreboard(sb)); break;
      default: throw new IllegalArgumentException(op);
    }
    return r;
  }

  // ---------------------------------------------------------------- scenario object factories
  static ResourceLocation rl(String s) { return ResourceLocation.parse(s); }

  @SuppressWarnings({"unchecked", "rawtypes"})
  static BlockState blockState(JsonObject o) {
    Block b = BuiltInRegistries.BLOCK.get(rl(o.get("name").getAsString()));
    BlockState s = b.defaultBlockState();
    if (o.has("properties")) {
      for (Map.Entry<String, JsonElement> e : o.getAsJsonObject("properties").entrySet()) {
        Property p = b.getStateDefinition().getProperty(e.getKey());
        if (p == null) throw new IllegalArgumentException("no property " + e.getKey() + " on " + o.get("name"));
        Optional v = p.getValue(e.getValue().getAsString());
        if (v.isEmpty()) throw new IllegalArgumentException("bad value " + e.getValue());
        s = (BlockState) s.setValue(p, (Comparable) v.get());
      }
    }
    return s;
  }

  static ItemStack stack(JsonObject o) {
    if (o.get("id").getAsString().equals("minecraft:air")) return ItemStack.EMPTY;
    DataResult<ItemStack> r = ItemStack.CODEC.parse(jsonOps, o);
    return r.getOrThrow(msg -> new IllegalArgumentException("stack: " + msg + " in " + o));
  }

  static Entity entity(JsonObject o) {
    EntityType<?> t = BuiltInRegistries.ENTITY_TYPE.get(rl(o.get("type").getAsString()));
    Entity e = t.create(level);
    if (e == null) throw new IllegalStateException("cannot create " + o.get("type"));
    if (o.has("on_fire") && o.get("on_fire").getAsBoolean()) e.setRemainingFireTicks(100);
    if (o.has("custom_name")) e.setCustomName(net.minecraft.network.chat.Component.literal(o.get("custom_name").getAsString()));
    if (o.has("mainhand") && e instanceof LivingEntity le) le.setItemSlot(EquipmentSlot.MAINHAND, stack(o.getAsJsonObject("mainhand")));
    if (o.has("size") && e instanceof net.minecraft.world.entity.monster.Slime s) s.setSize(o.get("size").getAsInt(), false);
    if (o.has("open_water") && e instanceof net.minecraft.world.entity.projectile.FishingHook h) {
      try {
        Field f = net.minecraft.world.entity.projectile.FishingHook.class.getDeclaredField("openWater");
        f.setAccessible(true);
        f.setBoolean(h, o.get("open_water").getAsBoolean());
      } catch (ReflectiveOperationException ex) { throw new IllegalStateException(ex); }
    }
    if (o.has("variant") && e instanceof net.minecraft.world.entity.animal.frog.Frog fr) {
      fr.setVariant(access.registryOrThrow(Registries.FROG_VARIANT).getHolderOrThrow(ResourceKey.create(Registries.FROG_VARIANT, rl(o.get("variant").getAsString()))));
    }
    return e;
  }

  static Entity presenceOnly(Class<?> c) throws Exception { return (Entity) unsafe.allocateInstance(c); }

  static String tagHex(Tag tag) throws IOException {
    ByteArrayOutputStream bytes = new ByteArrayOutputStream();
    NbtIo.writeAnyTag(tag, new DataOutputStream(bytes));
    return hex(bytes.toByteArray());
  }

  /** SNBT cannot spell an empty key, so the generator writes WRAP and it becomes "" here. */
  static Tag renameWrap(Tag tag) {
    if (tag instanceof CompoundTag compound) {
      CompoundTag out = new CompoundTag();
      for (String key : compound.getAllKeys()) out.put(key.equals("WRAP") ? "" : key, renameWrap(compound.get(key)));
      return out;
    }
    if (tag instanceof ListTag list) {
      ListTag out = new ListTag();
      for (Tag element : list) out.add(renameWrap(element));
      return out;
    }
    return tag;
  }

  static Tag[] wrongTags() {
    ListTag ints = new ListTag(); ints.add(IntTag.valueOf(1));
    ListTag compounds = new ListTag(); compounds.add(new CompoundTag());
    CompoundTag wrapper = new CompoundTag(); wrapper.put("", StringTag.valueOf("x"));
    ListTag wrapped = new ListTag(); wrapped.add(wrapper);
    return new Tag[] {
      ByteTag.valueOf((byte) 0), ByteTag.valueOf((byte) 1), ShortTag.valueOf((short) 2), IntTag.valueOf(256), LongTag.valueOf(4L),
      FloatTag.valueOf(2.5f), FloatTag.valueOf(256.0f), DoubleTag.valueOf(0.4), StringTag.valueOf("x"), StringTag.valueOf(""),
      new ListTag(), ints, compounds, wrapped, new CompoundTag(), wrapper,
      new ByteArrayTag(new byte[] {1}), new IntArrayTag(new int[] {1}), new LongArrayTag(new long[] {1}),
    };
  }

  /** One-step mutants of an NBT tree: removals, wrong-typed replacements, foreign `type` members. */
  static List<Tag> nbtMutants(Tag root) {
    List<Tag> out = new ArrayList<>();
    collectMutants(root, root, new ArrayList<>(), out);
    return out;
  }

  static void collectMutants(Tag root, Tag node, List<Object> path, List<Tag> out) {
    Tag[] wrong = wrongTags();
    if (!path.isEmpty()) {
      Tag removed = editAt(root, path, null);
      if (removed != null) out.add(removed);
      for (Tag w : wrong) {
        Tag replaced = editAt(root, path, w);
        if (replaced != null) out.add(replaced);
      }
    } else {
      for (Tag w : wrong) out.add(w);
    }
    if (node instanceof CompoundTag compound) {
      if (!compound.contains("type")) {
        for (Tag kind : new Tag[] {StringTag.valueOf("text"), StringTag.valueOf("translatable"), StringTag.valueOf("keybind"),
            StringTag.valueOf("score"), StringTag.valueOf("selector"), StringTag.valueOf("nbt"), StringTag.valueOf("bogus"), ByteTag.valueOf((byte) 1)}) {
          List<Object> typePath = new ArrayList<>(path);
          typePath.add("type");
          Tag added = editAt(root, typePath, kind);
          if (added != null) out.add(added);
        }
      }
      List<String> keys = new ArrayList<>(compound.getAllKeys());
      Collections.sort(keys);
      for (String key : keys) {
        List<Object> child = new ArrayList<>(path);
        child.add(key);
        collectMutants(root, compound.get(key), child, out);
      }
    } else if (node instanceof ListTag list) {
      for (int i = 0; i < list.size(); i++) {
        List<Object> child = new ArrayList<>(path);
        child.add(i);
        collectMutants(root, list.get(i), child, out);
      }
    }
  }

  /** Copy of root with the node at path replaced by value (removed when value is null); null when illegal. */
  static Tag editAt(Tag root, List<Object> path, Tag value) {
    try {
      Tag copy = root.copy();
      Tag parent = copy;
      for (int i = 0; i < path.size() - 1; i++) {
        Object step = path.get(i);
        parent = step instanceof String key ? ((CompoundTag) parent).get(key) : ((ListTag) parent).get((Integer) step);
      }
      Object last = path.get(path.size() - 1);
      if (last instanceof String key) {
        CompoundTag compound = (CompoundTag) parent;
        if (value == null) compound.remove(key); else compound.put(key, value.copy());
      } else {
        ListTag list = (ListTag) parent;
        if (value == null) list.remove((int) (Integer) last); else list.set((Integer) last, value.copy());
      }
      return copy;
    } catch (RuntimeException e) {
      return null;
    }
  }

  static byte[] unhex(String text) {
    byte[] out = new byte[text.length() / 2];
    for (int i = 0; i < out.length; i++) out[i] = (byte) Integer.parseInt(text.substring(2 * i, 2 * i + 2), 16);
    return out;
  }

  static String hex(byte[] b) {
    StringBuilder sb = new StringBuilder();
    for (byte x : b) sb.append(String.format("%02x", x));
    return sb.toString();
  }

  static String wire(ItemStack s) {
    RegistryFriendlyByteBuf buf = new RegistryFriendlyByteBuf(Unpooled.buffer(), access);
    ItemStack.OPTIONAL_STREAM_CODEC.encode(buf, s);
    byte[] b = new byte[buf.readableBytes()];
    buf.readBytes(b);
    return hex(b);
  }

  // ---------------------------------------------------------------- run one scenario
  @SuppressWarnings({"unchecked", "rawtypes"})
  static JsonObject run(JsonObject sc) throws Throwable {
    scenarioLevel = sc.has("level") ? sc.getAsJsonObject("level") : new JsonObject();
    JsonObject p = sc.getAsJsonObject("params");
    ResourceKey<LootTable> key = ResourceKey.create(Registries.LOOT_TABLE, rl(sc.get("table").getAsString()));
    LootTable table = sc.has("table_json")
      ? LootTable.DIRECT_CODEC.parse(jsonOps, sc.get("table_json")).getOrThrow(msg -> new IllegalArgumentException("table: " + msg))
      : res.fullRegistries().getLootTable(key);
    LootParams.Builder b = new LootParams.Builder(level);
    if (p.has("origin")) { JsonArray o = p.getAsJsonArray("origin"); b.withParameter(LootContextParams.ORIGIN, new Vec3(o.get(0).getAsDouble(), o.get(1).getAsDouble(), o.get(2).getAsDouble())); }
    if (p.has("block_state")) b.withParameter(LootContextParams.BLOCK_STATE, blockState(p.getAsJsonObject("block_state")));
    if (p.has("tool")) b.withParameter(LootContextParams.TOOL, stack(p.getAsJsonObject("tool")));
    if (p.has("block_entity")) { scenarioBlockEntity = p.getAsJsonObject("block_entity"); b.withParameter(LootContextParams.BLOCK_ENTITY, (net.minecraft.world.level.block.entity.BlockEntity) makeBlockEntity()); }
    if (p.has("explosion_radius")) b.withParameter(LootContextParams.EXPLOSION_RADIUS, p.get("explosion_radius").getAsFloat());
    if (p.has("this_entity")) b.withParameter(LootContextParams.THIS_ENTITY, entity(p.getAsJsonObject("this_entity")));
    if (p.has("attacking_entity")) b.withParameter(LootContextParams.ATTACKING_ENTITY, entity(p.getAsJsonObject("attacking_entity")));
    if (p.has("direct_attacking_entity")) b.withParameter(LootContextParams.DIRECT_ATTACKING_ENTITY, entity(p.getAsJsonObject("direct_attacking_entity")));
    if (p.has("last_damage_player") && p.get("last_damage_player").getAsBoolean()) b.withParameter(LootContextParams.LAST_DAMAGE_PLAYER, (net.minecraft.world.entity.player.Player) presenceOnly(net.minecraft.server.level.ServerPlayer.class));
    if (p.has("damage_source")) {
      JsonObject d = p.getAsJsonObject("damage_source");
      Holder<DamageType> type = access.registryOrThrow(Registries.DAMAGE_TYPE).getHolderOrThrow(ResourceKey.create(Registries.DAMAGE_TYPE, rl(d.get("type").getAsString())));
      Entity direct = d.has("direct_entity") ? entity(d.getAsJsonObject("direct_entity")) : null;
      Entity source = d.has("source_entity") ? entity(d.getAsJsonObject("source_entity")) : null;
      b.withParameter(LootContextParams.DAMAGE_SOURCE, new DamageSource(type, direct, source));
    }
    if (sc.has("luck")) b.withLuck(sc.get("luck").getAsFloat());
    LootContextParamSet set = table.getParamSet();
    LootParams params = b.create(set);

    long seed = sc.get("seed").getAsLong();
    if (sc.has("fill")) {
      net.minecraft.world.SimpleContainer container = new net.minecraft.world.SimpleContainer(sc.get("fill").getAsInt());
      if (sc.has("fill_existing")) {
        for (Map.Entry<String, JsonElement> e : sc.getAsJsonObject("fill_existing").entrySet()) container.setItem(Integer.parseInt(e.getKey()), stack(e.getValue().getAsJsonObject()));
      }
      table.fill(container, params, seed);
      JsonObject r = new JsonObject();
      r.addProperty("name", sc.get("name").getAsString());
      JsonArray slots = new JsonArray();
      for (int i = 0; i < container.getContainerSize(); i++) slots.add(wire(container.getItem(i)));
      r.add("stacks", slots);
      r.addProperty("rng_next", 0);
      return r;
    }
    if (sc.has("sequence")) {
      JsonObject q = sc.getAsJsonObject("sequence");
      net.minecraft.world.RandomSequences sequences = new net.minecraft.world.RandomSequences(q.get("world_seed").getAsLong());
      if (q.has("salt")) sequences.setSeedDefaults(q.get("salt").getAsInt(), q.get("include_world_seed").getAsBoolean(), q.get("include_sequence_id").getAsBoolean());
      ResourceLocation sequenceId = rl(q.get("id").getAsString());
      Constructor<LootContext> sctor = LootContext.class.getDeclaredConstructor(LootParams.class, RandomSource.class, HolderGetter.Provider.class);
      sctor.setAccessible(true);
      JsonArray perRoll = new JsonArray();
      for (int i = 0; i < q.get("rolls").getAsInt(); i++) {
        LootContext sctx = sctor.newInstance(params, sequences.get(sequenceId), lookup);
        List<ItemStack> produced = new ArrayList<>();
        table.getRandomItems(sctx, produced::add);
        StringBuilder sb = new StringBuilder();
        for (ItemStack st : produced) { if (sb.length() > 0) sb.append(','); sb.append(wire(st)); }
        perRoll.add(sb.toString());
      }
      net.minecraft.nbt.CompoundTag saved = sequences.save(new net.minecraft.nbt.CompoundTag(), access);
      long[] state = saved.getCompound("sequences").getCompound(sequenceId.toString()).getLongArray("source");
      JsonObject r = new JsonObject();
      r.addProperty("name", sc.get("name").getAsString());
      r.add("stacks", perRoll);
      r.addProperty("rng_next", state[0] + "," + state[1]);
      return r;
    }
    RandomSource rnd = RandomSource.create(seed);
    Constructor<LootContext> ctor = LootContext.class.getDeclaredConstructor(LootParams.class, RandomSource.class, HolderGetter.Provider.class);
    ctor.setAccessible(true);
    LootContext ctx = ctor.newInstance(params, rnd, lookup);
    List<ItemStack> out = new ArrayList<>();
    table.getRandomItems(ctx, out::add);

    JsonObject r = new JsonObject();
    r.addProperty("name", sc.get("name").getAsString());
    JsonArray stacks = new JsonArray();
    for (ItemStack s : out) stacks.add(wire(s));
    r.add("stacks", stacks);
    r.addProperty("rng_next", rnd.nextInt());
    return r;
  }


  // ---------------------------------------------------------------- registry facts export
  static String id(Holder<?> h) { return h.unwrapKey().orElseThrow().location().toString(); }

  static JsonArray ids(Iterable<? extends Holder<?>> hs) {
    JsonArray a = new JsonArray();
    for (Holder<?> h : hs) a.add(id(h));
    return a;
  }

  @SuppressWarnings({"unchecked", "rawtypes"})
  static JsonObject tagsOf(net.minecraft.core.Registry<?> reg) {
    JsonObject o = new JsonObject();
    java.util.TreeMap<String, JsonArray> sorted = new java.util.TreeMap<>();
    reg.getTags().forEach(pair -> {
      HolderSet.Named named = (HolderSet.Named) pair.getSecond();
      JsonArray arr = new JsonArray();
      named.stream().forEach(h -> arr.add(id((Holder<?>) h)));
      sorted.put(((TagKey<?>) pair.getFirst()).location().toString(), arr);
    });
    sorted.forEach(o::add);
    return o;
  }

  @SuppressWarnings({"unchecked", "rawtypes"})
  static JsonArray registryOrder(net.minecraft.core.Registry reg) {
    JsonArray a = new JsonArray();
    for (int i = 0; i < reg.size(); i++) {
      Object v = reg.byId(i);
      a.add(reg.getKey(v).toString());
    }
    return a;
  }

  static JsonObject cost(Enchantment.Cost c) {
    JsonObject o = new JsonObject();
    o.addProperty("base", c.base());
    o.addProperty("per_level_above_first", c.perLevelAboveFirst());
    return o;
  }

  static JsonObject exportFacts() {
    JsonObject root = new JsonObject();
    root.addProperty("format", "cinderstone-loot-facts-v1");
    root.addProperty("minecraft", "1.21");
    net.minecraft.core.Registry<Enchantment> er = access.registryOrThrow(Registries.ENCHANTMENT);
    JsonArray enchs = new JsonArray();
    for (int i = 0; i < er.size(); i++) {
      Enchantment e = er.byId(i);
      Holder<Enchantment> h = er.getHolder(i).orElseThrow();
      JsonObject o = new JsonObject();
      o.addProperty("id", id(h));
      o.addProperty("weight", e.getWeight());
      o.addProperty("max_level", e.getMaxLevel());
      o.add("min_cost", cost(e.definition().minCost()));
      o.add("max_cost", cost(e.definition().maxCost()));
      o.addProperty("anvil_cost", e.getAnvilCost());
      JsonArray slots = new JsonArray();
      for (EquipmentSlotGroup g : e.definition().slots()) slots.add(g.getSerializedName());
      o.add("slots", slots);
      o.add("supported_items", ids(e.definition().supportedItems()));
      if (e.definition().primaryItems().isPresent()) o.add("primary_items", ids(e.definition().primaryItems().get())); else o.add("primary_items", JsonNull.INSTANCE);
      o.add("exclusive_set", ids(e.exclusiveSet()));
      enchs.add(o);
    }
    root.add("enchantments", enchs);
    JsonObject value = new JsonObject();
    JsonArray disabled = new JsonArray();
    for (Item item : BuiltInRegistries.ITEM) {
      String name = BuiltInRegistries.ITEM.getKey(item).toString();
      int v = item.getEnchantmentValue();
      if (v != 0) value.addProperty(name, v);
      if (!item.isEnabled(FeatureFlags.VANILLA_SET)) disabled.add(name);
    }
    JsonArray instant = new JsonArray();
    for (net.minecraft.world.effect.MobEffect effect : BuiltInRegistries.MOB_EFFECT) if (effect.isInstantenous()) instant.add(BuiltInRegistries.MOB_EFFECT.getKey(effect).toString());
    root.add("instant_mob_effects", instant);
    root.add("item_enchantment_value", value);
    root.add("disabled_items", disabled);
    JsonObject regs = new JsonObject();
    regs.add("item", registryOrder(BuiltInRegistries.ITEM));
    regs.add("block", registryOrder(BuiltInRegistries.BLOCK));
    regs.add("potion", registryOrder(BuiltInRegistries.POTION));
    regs.add("mob_effect", registryOrder(BuiltInRegistries.MOB_EFFECT));
    regs.add("entity_type", registryOrder(BuiltInRegistries.ENTITY_TYPE));
    regs.add("enchantment", registryOrder(er));
    regs.add("instrument", registryOrder(access.registryOrThrow(Registries.INSTRUMENT)));
    regs.add("trim_material", registryOrder(access.registryOrThrow(Registries.TRIM_MATERIAL)));
    regs.add("trim_pattern", registryOrder(access.registryOrThrow(Registries.TRIM_PATTERN)));
    regs.add("damage_type", registryOrder(access.registryOrThrow(Registries.DAMAGE_TYPE)));
    regs.add("biome", registryOrder(access.registryOrThrow(Registries.BIOME)));
    regs.add("map_decoration_type", registryOrder(BuiltInRegistries.MAP_DECORATION_TYPE));
    root.add("registries", regs);
    JsonObject tags = new JsonObject();
    tags.add("item", tagsOf(BuiltInRegistries.ITEM));
    tags.add("block", tagsOf(BuiltInRegistries.BLOCK));
    tags.add("enchantment", tagsOf(er));
    tags.add("damage_type", tagsOf(access.registryOrThrow(Registries.DAMAGE_TYPE)));
    tags.add("entity_type", tagsOf(BuiltInRegistries.ENTITY_TYPE));
    tags.add("biome", tagsOf(access.registryOrThrow(Registries.BIOME)));
    tags.add("instrument", tagsOf(access.registryOrThrow(Registries.INSTRUMENT)));
    root.add("tags", tags);
    return root;
  }

  public static void main(String[] a) throws Throwable {
    boot();
    switch (a[0]) {
      case "run": {
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        int failed = 0;
        for (JsonElement e : in) {
          JsonObject sc = e.getAsJsonObject();
          try { outArr.add(run(sc)); }
          catch (Throwable t) {
            failed++;
            JsonObject r = new JsonObject();
            r.addProperty("name", sc.get("name").getAsString());
            r.addProperty("error", t.getClass().getSimpleName() + ": " + String.valueOf(t.getMessage()));
            outArr.add(r);
          }
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("scenarios=" + in.size() + " failed=" + failed);
        break;
      }
      case "parse": {
        // Codec accept/reject parity: parse each table JSON with LootTable.DIRECT_CODEC.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject r = new JsonObject();
          try {
            DataResult<LootTable> result = LootTable.DIRECT_CODEC.parse(jsonOps, e);
            r.addProperty("ok", result.result().isPresent());
            if (result.error().isPresent()) r.addProperty("error", result.error().get().message());
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("parsed=" + in.size());
        break;
      }
      case "component": {
        // ComponentSerialization.CODEC: accept/reject, the NBT network form and the JSON re-encoding.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject r = new JsonObject();
          try {
            DataResult<net.minecraft.network.chat.Component> result = net.minecraft.network.chat.ComponentSerialization.CODEC.parse(jsonOps, e);
            r.addProperty("ok", result.result().isPresent());
            if (result.error().isPresent()) r.addProperty("error", result.error().get().message());
            if (result.result().isPresent()) {
              net.minecraft.network.chat.Component c = result.result().get();
              Tag nbt = net.minecraft.network.chat.ComponentSerialization.CODEC.encodeStart(nbtOps, c).getOrThrow(m -> new IllegalStateException(m));
              ByteArrayOutputStream bytes = new ByteArrayOutputStream();
              NbtIo.writeAnyTag(nbt, new DataOutputStream(bytes));
              r.addProperty("nbt", hex(bytes.toByteArray()));
              r.addProperty("snbt", nbt.toString());
              JsonElement json = net.minecraft.network.chat.ComponentSerialization.CODEC.encodeStart(jsonOps, c).getOrThrow(m -> new IllegalStateException(m));
              r.addProperty("json", net.minecraft.util.GsonHelper.toStableString(json));
              r.addProperty("string", c.getString());
              r.addProperty("json_gson", net.minecraft.network.chat.Component.Serializer.toJson(c, access));
            }
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("components=" + in.size());
        break;
      }
      case "component-nbt": {
        // ComponentSerialization.CODEC over NbtOps. Input: JSON array of SNBT strings. With a
        // fourth argument "mutate" every input is also mutated one step at a time (each member or
        // element removed, each node replaced by a wrong-typed tag, foreign `type` members added)
        // and the mutants are decided too. Output rows: in (hex of the tag), ok, out (hex of the
        // codec's NbtOps re-encoding of the decoded component).
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        boolean mutate = a.length > 3 && a[3].equals("mutate");
        LinkedHashMap<String, Tag> inputs = new LinkedHashMap<>();
        for (JsonElement e : in) {
          Tag base;
          try {
            base = new TagParser(new com.mojang.brigadier.StringReader(e.getAsString())).readValue();
          } catch (com.mojang.brigadier.exceptions.CommandSyntaxException bad) {
            System.err.println("skipped SNBT " + e.getAsString() + ": " + bad.getMessage());
            continue;
          }
          base = renameWrap(base);
          inputs.putIfAbsent(tagHex(base), base);
        }
        if (mutate) {
          for (Tag base : new ArrayList<>(inputs.values())) {
            for (Tag mutant : nbtMutants(base)) inputs.putIfAbsent(tagHex(mutant), mutant);
          }
        }
        JsonArray outArr = new JsonArray();
        for (Map.Entry<String, Tag> entry : inputs.entrySet()) {
          JsonObject r = new JsonObject();
          r.addProperty("in", entry.getKey());
          try {
            DataResult<net.minecraft.network.chat.Component> result = net.minecraft.network.chat.ComponentSerialization.CODEC.parse(nbtOps, entry.getValue());
            r.addProperty("ok", result.result().isPresent());
            if (result.error().isPresent()) r.addProperty("error", result.error().get().message());
            if (result.result().isPresent()) {
              Tag out = net.minecraft.network.chat.ComponentSerialization.CODEC.encodeStart(nbtOps, result.result().get()).getOrThrow(m -> new IllegalStateException(m));
              r.addProperty("out", tagHex(out));
            }
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("component-nbt=" + inputs.size());
        break;
      }
      case "saved-data": {
        // The original DimensionDataStorage / SavedData / RandomSequences / MapIndex over a real
        // temporary directory. Input: JSON array of scenarios {world_seed, steps:[{op, ...}]};
        // output: per scenario, one result object per step. Ops: put_snbt, put_hex, delete, get,
        // compute, free_map_id, draw, reset, clear, set_dirty, save, read_tag.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject scenario = e.getAsJsonObject();
          long worldSeed = scenario.get("world_seed").getAsLong();
          Path dir = Files.createTempDirectory("saved-data-oracle");
          Map<String, byte[]> put = new HashMap<>();
          try {
            net.minecraft.world.level.storage.DimensionDataStorage storage =
                new net.minecraft.world.level.storage.DimensionDataStorage(dir.toFile(), net.minecraft.util.datafix.DataFixers.getDataFixer(), access);
            JsonArray results = new JsonArray();
            net.minecraft.world.level.storage.CommandStorage[] commandStorage = new net.minecraft.world.level.storage.CommandStorage[1];
            for (JsonElement stepElement : scenario.getAsJsonArray("steps")) {
              JsonObject step = stepElement.getAsJsonObject();
              JsonObject r = new JsonObject();
              try {
                String op = step.get("op").getAsString();
                switch (op) {
                  case "put_snbt": {
                    String name = step.get("name").getAsString();
                    CompoundTag root = new CompoundTag();
                    root.put("data", renameWrap(new TagParser(new com.mojang.brigadier.StringReader(step.get("snbt").getAsString())).readValue()));
                    if (!step.has("data_version")) { NbtUtils.addCurrentDataVersion(root); }
                    else if (!step.get("data_version").isJsonNull()) { root.putInt("DataVersion", step.get("data_version").getAsInt()); }
                    byte[] bytes;
                    ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                    if (step.has("gzip") && !step.get("gzip").getAsBoolean()) {
                      NbtIo.write(root, new DataOutputStream(buffer));
                    } else {
                      NbtIo.writeCompressed(root, buffer);
                    }
                    bytes = buffer.toByteArray();
                    Files.write(dir.resolve(name + ".dat"), bytes);
                    put.put(name, bytes);
                    r.addProperty("hex", hex(bytes));
                    break;
                  }
                  case "put_hex": {
                    String name = step.get("name").getAsString();
                    byte[] bytes = unhex(step.get("hex").getAsString());
                    Files.write(dir.resolve(name + ".dat"), bytes);
                    put.put(name, bytes);
                    break;
                  }
                  case "delete":
                    Files.deleteIfExists(dir.resolve(step.get("name").getAsString() + ".dat"));
                    break;
                  case "get":
                  case "compute":
                  case "set_dirty": {
                    String name = step.get("name").getAsString();
                    net.minecraft.world.level.saveddata.SavedData data;
                    if (name.equals("random_sequences")) {
                      var factory = net.minecraft.world.RandomSequences.factory(worldSeed);
                      data = op.equals("get") ? storage.get(factory, name) : storage.computeIfAbsent(factory, name);
                    } else if (name.equals("chunks")) {
                      var factory = net.minecraft.world.level.ForcedChunksSavedData.factory();
                      data = op.equals("get") ? storage.get(factory, name) : storage.computeIfAbsent(factory, name);
                    } else {
                      var factory = net.minecraft.world.level.saveddata.maps.MapIndex.factory();
                      data = op.equals("get") ? storage.get(factory, name) : storage.computeIfAbsent(factory, name);
                    }
                    r.addProperty("present", data != null);
                    if (data != null) {
                      if (op.equals("set_dirty")) data.setDirty();
                      r.addProperty("dirty", data.isDirty());
                      r.addProperty("data", tagHex(data.save(new CompoundTag(), access)));
                    }
                    break;
                  }
                  case "cs_get": {
                    // CommandStorage.get: an empty compound when absent.
                    if (commandStorage[0] == null) commandStorage[0] = new net.minecraft.world.level.storage.CommandStorage(storage);
                    r.addProperty("nbt", tagHex(commandStorage[0].get(ResourceLocation.parse(step.get("id").getAsString()))));
                    break;
                  }
                  case "cs_set": {
                    if (commandStorage[0] == null) commandStorage[0] = new net.minecraft.world.level.storage.CommandStorage(storage);
                    commandStorage[0].set(ResourceLocation.parse(step.get("id").getAsString()), (CompoundTag) renameWrap(new TagParser(new com.mojang.brigadier.StringReader(step.get("snbt").getAsString())).readValue()));
                    break;
                  }
                  case "cs_keys": {
                    if (commandStorage[0] == null) commandStorage[0] = new net.minecraft.world.level.storage.CommandStorage(storage);
                    JsonArray keys = new JsonArray();
                    commandStorage[0].keys().forEach(k -> keys.add(k.toString()));
                    r.add("keys", keys);
                    break;
                  }
                  case "fc_apply": {
                    // ServerLevel.setChunkForced: add or remove one packed chunk position, dirty on change.
                    var forced = storage.computeIfAbsent(net.minecraft.world.level.ForcedChunksSavedData.factory(), "chunks");
                    long packed = step.get("pos").getAsLong();
                    boolean changed = step.get("forced").getAsBoolean() ? forced.getChunks().add(packed) : forced.getChunks().remove(packed);
                    if (changed) forced.setDirty();
                    r.addProperty("changed", changed);
                    if (!step.has("quiet") || !step.get("quiet").getAsBoolean()) {
                      JsonArray all = new JsonArray();
                      for (long c : forced.getChunks().toLongArray()) all.add(c);
                      r.add("chunks", all);
                    }
                    r.addProperty("dirty", forced.isDirty());
                    break;
                  }
                  case "free_map_id": {
                    var index = storage.computeIfAbsent(net.minecraft.world.level.saveddata.maps.MapIndex.factory(), "idcounts");
                    r.addProperty("id", index.getFreeAuxValueForMap().id());
                    r.addProperty("dirty", index.isDirty());
                    break;
                  }
                  case "draw": {
                    var sequences = storage.computeIfAbsent(net.minecraft.world.RandomSequences.factory(worldSeed), "random_sequences");
                    RandomSource random = sequences.get(ResourceLocation.parse(step.get("id").getAsString()));
                    JsonArray draws = new JsonArray();
                    for (int i = 0; i < step.get("n").getAsInt(); i++) draws.add(random.nextLong());
                    r.add("draws", draws);
                    r.addProperty("dirty", sequences.isDirty());
                    break;
                  }
                  case "reset": {
                    var sequences = storage.computeIfAbsent(net.minecraft.world.RandomSequences.factory(worldSeed), "random_sequences");
                    ResourceLocation id = ResourceLocation.parse(step.get("id").getAsString());
                    if (step.has("salt")) sequences.reset(id, step.get("salt").getAsInt(), step.get("include_world_seed").getAsBoolean(), step.get("include_sequence_id").getAsBoolean());
                    else sequences.reset(id);
                    r.addProperty("dirty", sequences.isDirty());
                    break;
                  }
                  case "clear": {
                    var sequences = storage.computeIfAbsent(net.minecraft.world.RandomSequences.factory(worldSeed), "random_sequences");
                    r.addProperty("cleared", sequences.clear());
                    break;
                  }
                  case "defaults": {
                    var sequences = storage.computeIfAbsent(net.minecraft.world.RandomSequences.factory(worldSeed), "random_sequences");
                    sequences.setSeedDefaults(step.get("salt").getAsInt(), step.get("include_world_seed").getAsBoolean(), step.get("include_sequence_id").getAsBoolean());
                    break;
                  }
                  case "save": {
                    storage.save();
                    JsonArray files = new JsonArray();
                    List<Path> listed;
                    try (var stream = Files.list(dir)) { listed = stream.sorted().toList(); }
                    for (Path file : listed) {
                      byte[] bytes = Files.readAllBytes(file);
                      String name = file.getFileName().toString();
                      name = name.substring(0, name.length() - 4);
                      JsonObject f = new JsonObject();
                      f.addProperty("name", name);
                      f.addProperty("rewritten", !Arrays.equals(bytes, put.get(name)));
                      f.addProperty("gzip", bytes.length >= 2 && (bytes[0] & 255) == 0x1f && (bytes[1] & 255) == 0x8b);
                      try {
                        // The NBT stream as written (member order included), without the gzip layer.
                        byte[] rawBytes = f.get("gzip").getAsBoolean() ? new java.util.zip.GZIPInputStream(new ByteArrayInputStream(bytes)).readAllBytes() : bytes;
                        f.addProperty("raw", hex(rawBytes));
                      } catch (Exception bad) {
                        // unreadable files are reported below
                      }
                      try {
                        CompoundTag tag;
                        if (f.get("gzip").getAsBoolean()) tag = NbtIo.readCompressed(new ByteArrayInputStream(bytes), NbtAccounter.unlimitedHeap());
                        else tag = NbtIo.read(new DataInputStream(new ByteArrayInputStream(bytes)));
                        f.addProperty("nbt", tagHex(tag));
                      } catch (Exception bad) {
                        f.addProperty("unreadable", true);
                      }
                      files.add(f);
                    }
                    r.add("files", files);
                    break;
                  }
                  case "read_tag": {
                    String name = step.get("name").getAsString();
                    var type = name.equals("random_sequences") ? net.minecraft.util.datafix.DataFixTypes.SAVED_DATA_RANDOM_SEQUENCES
                        : name.equals("chunks") ? net.minecraft.util.datafix.DataFixTypes.SAVED_DATA_FORCED_CHUNKS
                        : name.startsWith("command_storage_") ? net.minecraft.util.datafix.DataFixTypes.SAVED_DATA_COMMAND_STORAGE
                        : net.minecraft.util.datafix.DataFixTypes.SAVED_DATA_MAP_INDEX;
                    int version = step.has("version") ? step.get("version").getAsInt() : SharedConstants.getCurrentVersion().getDataVersion().getVersion();
                    r.addProperty("nbt", tagHex(storage.readTagFromDisk(name, type, version)));
                    break;
                  }
                  default: throw new IllegalArgumentException(op);
                }
              } catch (Throwable t) {
                r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
              }
              results.add(r);
            }
            outArr.add(results);
          } finally {
            try (var walk = Files.walk(dir)) { walk.sorted(Comparator.reverseOrder()).forEach(p -> p.toFile().delete()); }
          }
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("saved-data=" + in.size());
        break;
      }
      case "saved-data-mutants": {
        // One-step mutants of saved-data payloads, loaded by the original factory through a real
        // DimensionDataStorage. Input: [{name, world_seed, bases:[snbt]}]. Output rows:
        // {name, world_seed, payload (hex of the `data` compound), present, data (hex of save())}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        Path dir = Files.createTempDirectory("saved-data-mutants");
        try {
          for (JsonElement e : in) {
            JsonObject spec = e.getAsJsonObject();
            String name = spec.get("name").getAsString();
            long worldSeed = spec.get("world_seed").getAsLong();
            LinkedHashMap<String, Tag> payloads = new LinkedHashMap<>();
            for (JsonElement base : spec.getAsJsonArray("bases")) {
              Tag tag = renameWrap(new TagParser(new com.mojang.brigadier.StringReader(base.getAsString())).readValue());
              payloads.putIfAbsent(tagHex(tag), tag);
              for (Tag mutant : nbtMutants(tag)) payloads.putIfAbsent(tagHex(mutant), mutant);
            }
            for (Map.Entry<String, Tag> payload : payloads.entrySet()) {
              JsonObject r = new JsonObject();
              r.addProperty("name", name);
              r.addProperty("world_seed", worldSeed);
              r.addProperty("payload", payload.getKey());
              CompoundTag root = new CompoundTag();
              root.put("data", payload.getValue());
              NbtUtils.addCurrentDataVersion(root);
              Files.deleteIfExists(dir.resolve(name + ".dat"));
              NbtIo.writeCompressed(root, dir.resolve(name + ".dat"));
              net.minecraft.world.level.storage.DimensionDataStorage storage =
                  new net.minecraft.world.level.storage.DimensionDataStorage(dir.toFile(), net.minecraft.util.datafix.DataFixers.getDataFixer(), access);
              net.minecraft.world.level.saveddata.SavedData data = null;
              if (name.startsWith("command_storage_")) {
                // CommandStorage hides its container: probe it through the public API. The
                // namespace is the file name suffix; the keys come from the file's own contents.
                String namespace = name.substring("command_storage_".length());
                var commandStorage = new net.minecraft.world.level.storage.CommandStorage(storage);
                JsonArray keys = new JsonArray();
                JsonObject values = new JsonObject();
                CompoundTag contents = payload.getValue() instanceof CompoundTag c ? c.getCompound("contents") : new CompoundTag();
                java.util.Set<String> probe = new java.util.TreeSet<>(contents.getAllKeys());
                probe.add("absent");
                for (String key : probe) {
                  ResourceLocation id = ResourceLocation.fromNamespaceAndPath(namespace, key);
                  values.addProperty(key, tagHex(commandStorage.get(id)));
                }
                commandStorage.keys().forEach(k -> keys.add(k.toString()));
                r.add("keys", keys);
                r.add("values", values);
                r.addProperty("present", true);
                outArr.add(r);
                continue;
              }
              if (name.equals("random_sequences")) data = storage.get(net.minecraft.world.RandomSequences.factory(worldSeed), name);
              else if (name.equals("chunks")) data = storage.get(net.minecraft.world.level.ForcedChunksSavedData.factory(), name);
              else data = storage.get(net.minecraft.world.level.saveddata.maps.MapIndex.factory(), name);
              r.addProperty("present", data != null);
              if (data != null) r.addProperty("data", tagHex(data.save(new CompoundTag(), access)));
              outArr.add(r);
            }
          }
        } finally {
          try (var walk = Files.walk(dir)) { walk.sorted(Comparator.reverseOrder()).forEach(p -> p.toFile().delete()); }
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("saved-data-mutants=" + outArr.size());
        break;
      }
      case "scoreboard": {
        // The original Scoreboard/ServerScoreboard driven by scripted operations. Input: JSON array
        // of scenarios {steps:[{op,...}]} or {load: <hex of a scoreboard.dat payload>, steps:[...]};
        // output per step: error, return value, broadcast packet frames (id + payload) and dumps.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject scenario = e.getAsJsonObject();
          scoreBroadcasts.clear();
          net.minecraft.server.ServerScoreboard sb = makeScoreboard();
          JsonArray results = new JsonArray();
          if (scenario.has("load")) {
            JsonObject r = new JsonObject();
            try {
              CompoundTag payload = (CompoundTag) NbtIo.readAnyTag(new DataInputStream(new ByteArrayInputStream(unhex(scenario.get("load").getAsString()))), NbtAccounter.unlimitedHeap());
              new net.minecraft.world.scores.ScoreboardSaveData(sb).load(payload, access);
            } catch (Throwable t) {
              r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
            }
            results.add(r);
          }
          for (JsonElement stepElement : scenario.getAsJsonArray("steps")) {
            JsonObject r;
            scoreBroadcasts.clear();
            try {
              r = scoreboardStep(sb, stepElement.getAsJsonObject(), null);
            } catch (Throwable t) {
              r = new JsonObject();
              r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
            }
            JsonArray frames = new JsonArray();
            for (net.minecraft.network.protocol.Packet<?> p : scoreBroadcasts) {
              try { frames.add(frame(p)); } catch (Throwable t) { frames.add("ERROR"); }
            }
            if (frames.size() > 0) r.add("broadcast", frames);
            results.add(r);
          }
          outArr.add(results);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("scoreboard=" + in.size());
        break;
      }
      case "scoreboard-facts": {
        // Registries behind stat criteria (`minecraft.mined:minecraft.stone`).
        JsonObject facts = new JsonObject();
        JsonArray types = new JsonArray();
        for (net.minecraft.stats.StatType<?> type : net.minecraft.core.registries.BuiltInRegistries.STAT_TYPE) {
          JsonObject t = new JsonObject();
          t.addProperty("id", net.minecraft.core.registries.BuiltInRegistries.STAT_TYPE.getKey(type).toString());
          t.addProperty("registry", type.getRegistry().key().location().toString());
          types.add(t);
        }
        facts.add("stat_types", types);
        JsonArray custom = new JsonArray();
        for (ResourceLocation id : net.minecraft.core.registries.BuiltInRegistries.CUSTOM_STAT.keySet()) custom.add(id.toString());
        facts.add("custom_stats", custom);
        JsonArray names = new JsonArray();
        for (String n : ObjectiveCriteria.getCustomCriteriaNames()) names.add(n);
        facts.add("custom_criteria", names);
        Files.writeString(Path.of(a[1]), GSON.toJson(facts));
        break;
      }
      case "scoreboard-load-mutants": {
        // One-step mutants of scoreboard.dat payloads loaded by the original ScoreboardSaveData.
        // Input: JSON array of payload hex strings. Output rows: {payload, error?, dump?}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        LinkedHashMap<String, Tag> payloads = new LinkedHashMap<>();
        for (JsonElement e : in) {
          Tag base = NbtIo.readAnyTag(new DataInputStream(new ByteArrayInputStream(unhex(e.getAsString()))), NbtAccounter.unlimitedHeap());
          payloads.putIfAbsent(tagHex(base), base);
          for (Tag mutant : nbtMutants(base)) payloads.putIfAbsent(tagHex(mutant), mutant);
        }
        JsonArray outArr = new JsonArray();
        for (Map.Entry<String, Tag> payload : payloads.entrySet()) {
          JsonObject r = new JsonObject();
          r.addProperty("payload", payload.getKey());
          try {
            net.minecraft.server.ServerScoreboard sb = makeScoreboard();
            if (!(payload.getValue() instanceof CompoundTag compound)) throw new IllegalArgumentException("not a compound");
            new net.minecraft.world.scores.ScoreboardSaveData(sb).load(compound, access);
            r.add("dump", dumpScoreboard(sb));
            r.addProperty("data", tagHex(new net.minecraft.world.scores.ScoreboardSaveData(sb).save(new CompoundTag(), access)));
          } catch (Throwable t) {
            r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("scoreboard-load-mutants=" + outArr.size());
        break;
      }
      case "tags": {
        // The original TagLoader over folder packs on disk. Input: JSON array of scenarios
        // {known:[ids], packs:[{id, files:{"ns:path":text}}]}; output per scenario:
        // {tags:{id:[values in collection order]}} (ids sorted).
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject scenario = e.getAsJsonObject();
          Path root = Files.createTempDirectory("tags-oracle");
          try {
            List<PackResources> packs = new ArrayList<>();
            for (JsonElement packElement : scenario.getAsJsonArray("packs")) {
              JsonObject pack = packElement.getAsJsonObject();
              Path dir = root.resolve(pack.get("id").getAsString());
              Files.createDirectories(dir);
              for (Map.Entry<String, JsonElement> file : pack.getAsJsonObject("files").entrySet()) {
                String[] parts = file.getKey().split(":", 2);
                Path target = dir.resolve("data").resolve(parts[0]).resolve("tags/test").resolve(parts[1] + ".json");
                Files.createDirectories(target.getParent());
                Files.writeString(target, file.getValue().getAsString());
              }
              packs.add(new PathPackResources(new PackLocationInfo(pack.get("id").getAsString(), net.minecraft.network.chat.Component.literal(pack.get("id").getAsString()), PackSource.WORLD, Optional.empty()), dir));
            }
            Set<String> known = new HashSet<>();
            for (JsonElement k : scenario.getAsJsonArray("known")) known.add(k.getAsString());
            MultiPackResourceManager manager = new MultiPackResourceManager(PackType.SERVER_DATA, packs);
            net.minecraft.tags.TagLoader<String> loader = new net.minecraft.tags.TagLoader<>(
                id -> known.contains(id.toString()) ? Optional.of(id.toString()) : Optional.empty(), "tags/test");
            Map<ResourceLocation, Collection<String>> built;
            try {
              built = loader.loadAndBuild(manager);
            } catch (StackOverflowError overflow) {
              // DependencySorter.isCyclic recurses forever once a tag depends on itself.
              JsonObject failed = new JsonObject();
              failed.addProperty("error", "StackOverflowError");
              outArr.add(failed);
              manager.close();
              continue;
            }
            TreeMap<String, JsonArray> sorted = new TreeMap<>();
            for (Map.Entry<ResourceLocation, Collection<String>> entry : built.entrySet()) {
              JsonArray values = new JsonArray();
              for (String v : entry.getValue()) values.add(v);
              sorted.put(entry.getKey().toString(), values);
            }
            JsonObject r = new JsonObject();
            JsonObject tags = new JsonObject();
            for (Map.Entry<String, JsonArray> entry : sorted.entrySet()) tags.add(entry.getKey(), entry.getValue());
            r.add("tags", tags);
            outArr.add(r);
            manager.close();
          } finally {
            try (var walk = Files.walk(root)) { walk.sorted(Comparator.reverseOrder()).forEach(path -> path.toFile().delete()); }
          }
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("tags=" + in.size());
        break;
      }
      case "snbt": {
        // TagParser.parseTag over each input string: {ok, nbt} (NbtIo.writeAnyTag) or {ok:false, error}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject r = new JsonObject();
          try {
            CompoundTag tag = net.minecraft.nbt.TagParser.parseTag(e.getAsString());
            r.addProperty("ok", true);
            r.addProperty("nbt", tagHex(tag));
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("error", t.getClass().getSimpleName() + ": " + String.valueOf(t.getMessage()).replaceAll("[^\\x20-\\x7e]", "?"));
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("snbt=" + outArr.size());
        break;
      }
      case "nbt-path": {
        // NbtPathArgument.NbtPath: parse each path, then run one operation on a parsed root
        // compound: {ok, parsed, count?|tags?, root?} or {ok:false, stage, error}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject spec = e.getAsJsonObject();
          JsonObject r = new JsonObject();
          String stage = "parse";
          try {
            net.minecraft.commands.arguments.NbtPathArgument.NbtPath path = net.minecraft.commands.arguments.NbtPathArgument.NbtPath.of(spec.get("path").getAsString());
            r.addProperty("parsed", path.asString());
            if (spec.has("root")) {
              stage = "op";
              CompoundTag root = net.minecraft.nbt.TagParser.parseTag(spec.get("root").getAsString());
              String op = spec.get("op").getAsString();
              JsonArray tags = new JsonArray();
              switch (op) {
                case "get" -> { for (Tag t : path.get(root)) tags.add(tagHex(t)); r.add("tags", tags); }
                case "count" -> r.addProperty("count", path.countMatching(root));
                case "get_or_create" -> { for (Tag t : path.getOrCreate(root, CompoundTag::new)) tags.add(tagHex(t)); r.add("tags", tags); }
                case "set" -> r.addProperty("count", path.set(root, new net.minecraft.nbt.TagParser(new com.mojang.brigadier.StringReader(spec.get("value").getAsString())).readValue()));
                case "remove" -> r.addProperty("count", path.remove(root));
                case "insert" -> {
                  List<Tag> values = new ArrayList<>();
                  for (JsonElement v : spec.getAsJsonArray("values")) values.add(new net.minecraft.nbt.TagParser(new com.mojang.brigadier.StringReader(v.getAsString())).readValue());
                  r.addProperty("count", path.insert(spec.get("index").getAsInt(), root, values));
                }
                default -> throw new IllegalArgumentException(op);
              }
              r.addProperty("root", tagHex(root));
            }
            r.addProperty("ok", true);
          } catch (com.mojang.brigadier.exceptions.CommandSyntaxException t) {
            r.addProperty("ok", false);
            r.addProperty("stage", stage);
            r.addProperty("error", "syntax");
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("stage", stage);
            r.addProperty("error", t.getClass().getSimpleName());
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("nbt-path=" + outArr.size());
        break;
      }
      case "advancement-parse": {
        // Advancement.CODEC over RegistryOps<JsonOps> for each JSON text: {ok} or {ok:false, error}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        RegistryOps<JsonElement> ops = RegistryOps.create(JsonOps.INSTANCE, access);
        for (JsonElement e : in) {
          JsonObject r = new JsonObject();
          try {
            JsonElement json = JsonParser.parseString(e.getAsString());
            net.minecraft.advancements.Advancement.CODEC.parse(ops, json).getOrThrow(m -> new IllegalArgumentException(m));
            r.addProperty("ok", true);
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("error", t.getClass().getSimpleName() + ": " + String.valueOf(t.getMessage()).replaceAll("[^\\x20-\\x7e]", "?"));
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("advancement-parse=" + outArr.size());
        break;
      }
      case "advancement-tree": {
        // The loaded vanilla tree: per node its parent, children in iteration order (identity-hash
        // order in the original) and display position; and the bytes of an Update Advancements
        // packet (every holder sorted by id, one removed id, one progress). Arguments: out, progress.json
        net.minecraft.server.ServerAdvancementManager mgr = res.getAdvancements();
        net.minecraft.advancements.AdvancementTree tree = mgr.tree();
        JsonObject out = new JsonObject();
        JsonArray roots = new JsonArray();
        for (net.minecraft.advancements.AdvancementNode n : tree.roots()) roots.add(n.holder().id().toString());
        out.add("roots", roots);
        JsonObject nodes = new JsonObject();
        for (net.minecraft.advancements.AdvancementNode n : tree.nodes()) {
          JsonObject o = new JsonObject();
          if (n.parent() != null) o.addProperty("parent", n.parent().holder().id().toString());
          JsonArray ch = new JsonArray();
          for (net.minecraft.advancements.AdvancementNode c : n.children()) ch.add(c.holder().id().toString());
          o.add("children", ch);
          n.advancement().display().ifPresent(d -> { o.addProperty("x", d.getX()); o.addProperty("y", d.getY()); });
          nodes.add(n.holder().id().toString(), o);
        }
        out.add("nodes", nodes);
        List<net.minecraft.advancements.AdvancementHolder> holders = new ArrayList<>(mgr.getAllAdvancements());
        holders.sort(java.util.Comparator.comparing(h -> h.id().toString()));
        JsonArray packets = new JsonArray();
        for (JsonElement specElement : JsonParser.parseString(Files.readString(Path.of(a[2]))).getAsJsonArray()) {
          JsonObject progressSpec = specElement.getAsJsonObject();
          net.minecraft.advancements.AdvancementHolder target = mgr.get(ResourceLocation.parse(progressSpec.get("advancement").getAsString()));
          net.minecraft.advancements.AdvancementProgress progress = net.minecraft.advancements.AdvancementProgress.CODEC.parse(JsonOps.INSTANCE, progressSpec.get("progress")).getOrThrow();
          progress.update(target.value().requirements());
          net.minecraft.network.RegistryFriendlyByteBuf buf = new net.minecraft.network.RegistryFriendlyByteBuf(io.netty.buffer.Unpooled.buffer(), access);
          boolean full = progressSpec.has("all_holders") && progressSpec.get("all_holders").getAsBoolean();
          net.minecraft.network.protocol.game.ClientboundUpdateAdvancementsPacket.STREAM_CODEC.encode(buf,
              new net.minecraft.network.protocol.game.ClientboundUpdateAdvancementsPacket(full, full ? holders : List.of(), java.util.Set.of(ResourceLocation.parse(progressSpec.get("removed").getAsString())), java.util.Map.of(target.id(), progress)));
          byte[] bytes = new byte[buf.readableBytes()];
          buf.readBytes(bytes);
          packets.add(hex(bytes));
        }
        out.add("packets", packets);
        Files.writeString(Path.of(a[1]), GSON.toJson(out));
        System.out.println("advancement-tree nodes=" + nodes.size());
        break;
      }
      case "advancement-visibility": {
        // AdvancementVisibilityEvaluator.evaluateVisibility from every root of the vanilla tree for
        // each given set of done advancements: the ids it reports visible. Input: [[done ids]].
        net.minecraft.advancements.AdvancementTree tree = res.getAdvancements().tree();
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          java.util.Set<String> done = new java.util.HashSet<>();
          for (JsonElement id : e.getAsJsonArray()) done.add(id.getAsString());
          java.util.TreeMap<String, Boolean> seen = new java.util.TreeMap<>();
          for (net.minecraft.advancements.AdvancementNode root : tree.roots()) {
            net.minecraft.server.advancements.AdvancementVisibilityEvaluator.evaluateVisibility(root,
                n -> done.contains(n.holder().id().toString()), (n, visible) -> seen.put(n.holder().id().toString(), visible));
          }
          JsonArray visible = new JsonArray();
          for (var entry : seen.entrySet()) if (entry.getValue()) visible.add(entry.getKey());
          outArr.add(visible);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("advancement-visibility=" + outArr.size());
        break;
      }
      case "inventory-trigger": {
        // InventoryChangeTrigger.TriggerInstance.matches for every criterion over every case: the
        // slot counts are computed as InventoryChangeTrigger.trigger does (empty, occupied, full at
        // the maximum stack size). Input {criteria:[conditions], cases:[{inventory:[{slot,item}],
        // changed:item}]}; output one string of 0/1 per case (a character per criterion).
        JsonObject input = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonObject();
        RegistryOps<JsonElement> ops = RegistryOps.create(JsonOps.INSTANCE, access);
        List<net.minecraft.advancements.critereon.InventoryChangeTrigger.TriggerInstance> instances = new ArrayList<>();
        for (JsonElement c : input.getAsJsonArray("criteria")) {
          instances.add(net.minecraft.advancements.critereon.InventoryChangeTrigger.TriggerInstance.CODEC.parse(ops, c).getOrThrow());
        }
        JsonArray outArr = new JsonArray();
        for (JsonElement e : input.getAsJsonArray("cases")) {
          JsonObject spec = e.getAsJsonObject();
          net.minecraft.world.entity.player.Inventory inventory = new net.minecraft.world.entity.player.Inventory(null);
          for (JsonElement slot : spec.getAsJsonArray("inventory")) {
            JsonObject o = slot.getAsJsonObject();
            inventory.setItem(o.get("slot").getAsInt(), stack(o.getAsJsonObject("item")));
          }
          ItemStack changed = stack(spec.getAsJsonObject("changed"));
          int full = 0, empty = 0, occupied = 0;
          for (int i = 0; i < inventory.getContainerSize(); i++) {
            ItemStack s2 = inventory.getItem(i);
            if (s2.isEmpty()) empty++; else { occupied++; if (s2.getCount() >= s2.getMaxStackSize()) full++; }
          }
          StringBuilder bits = new StringBuilder();
          for (var instance : instances) bits.append(instance.matches(inventory, changed, full, empty, occupied) ? '1' : '0');
          outArr.add(bits.toString());
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("inventory-trigger=" + outArr.size());
        break;
      }
      case "trigger-match": {
        // TriggerInstance.matches of entity-free triggers. Input [{trigger, conditions, event}],
        // output [true|false|"error"]. Block states are global state ids (Block.stateById).
        RegistryOps<JsonElement> ops = RegistryOps.create(JsonOps.INSTANCE, access);
        JsonArray outArr = new JsonArray();
        for (JsonElement e : JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray()) {
          JsonObject spec = e.getAsJsonObject();
          try {
            String trigger = spec.get("trigger").getAsString();
            JsonElement conditions = spec.get("conditions");
            JsonObject ev = spec.getAsJsonObject("event");
            net.minecraft.advancements.CriterionTrigger<?> type = BuiltInRegistries.TRIGGER_TYPES.get(ResourceLocation.parse(trigger));
            Object instance = type.codec().parse(ops, conditions).getOrThrow();
            Object result;
            String name = ResourceLocation.parse(trigger).getPath();
            java.util.function.Function<String, ItemStack> item = k -> stack(ev.getAsJsonObject(k));
            java.util.function.Function<String, net.minecraft.world.level.block.state.BlockState> state = k -> net.minecraft.world.level.block.Block.stateById(ev.get(k).getAsInt());
            java.lang.reflect.Method m;
            switch (name) {
              case "consume_item", "filled_bucket", "used_totem", "using_item", "shot_crossbow" -> {
                m = instance.getClass().getDeclaredMethod("matches", ItemStack.class); m.setAccessible(true); result = m.invoke(instance, item.apply("stack"));
              }
              case "enchanted_item", "item_durability_changed" -> {
                m = instance.getClass().getDeclaredMethod("matches", ItemStack.class, int.class); m.setAccessible(true); result = m.invoke(instance, item.apply("stack"), ev.get("value").getAsInt());
              }
              case "construct_beacon" -> {
                m = instance.getClass().getDeclaredMethod("matches", int.class); m.setAccessible(true); result = m.invoke(instance, ev.get("value").getAsInt());
              }
              case "used_ender_eye" -> {
                m = instance.getClass().getDeclaredMethod("matches", double.class); m.setAccessible(true); result = m.invoke(instance, ev.get("value").getAsDouble());
              }
              case "brewed_potion" -> {
                m = instance.getClass().getDeclaredMethod("matches", Holder.class); m.setAccessible(true);
                result = m.invoke(instance, BuiltInRegistries.POTION.getHolder(ResourceLocation.parse(ev.get("potion").getAsString())).orElseThrow());
              }
              case "changed_dimension" -> {
                m = instance.getClass().getDeclaredMethod("matches", ResourceKey.class, ResourceKey.class); m.setAccessible(true);
                result = m.invoke(instance, ResourceKey.create(net.minecraft.core.registries.Registries.DIMENSION, ResourceLocation.parse(ev.get("from").getAsString())),
                    ResourceKey.create(net.minecraft.core.registries.Registries.DIMENSION, ResourceLocation.parse(ev.get("to").getAsString())));
              }
              case "enter_block", "slide_down_block" -> {
                m = instance.getClass().getDeclaredMethod("matches", net.minecraft.world.level.block.state.BlockState.class); m.setAccessible(true); result = m.invoke(instance, state.apply("state"));
              }
              case "bee_nest_destroyed" -> {
                m = instance.getClass().getDeclaredMethod("matches", net.minecraft.world.level.block.state.BlockState.class, ItemStack.class, int.class); m.setAccessible(true);
                result = m.invoke(instance, state.apply("state"), item.apply("stack"), ev.get("value").getAsInt());
              }
              case "recipe_crafted", "crafter_recipe_crafted" -> {
                m = instance.getClass().getDeclaredMethod("matches", ResourceLocation.class, List.class); m.setAccessible(true);
                List<ItemStack> ingredients = new ArrayList<>();
                for (JsonElement i : ev.getAsJsonArray("ingredients")) ingredients.add(stack(i.getAsJsonObject()));
                result = m.invoke(instance, ResourceLocation.parse(ev.get("recipe").getAsString()), ingredients);
              }
              default -> throw new IllegalArgumentException(name);
            }
            outArr.add((Boolean) result);
          } catch (Throwable t) {
            outArr.add("error " + t);
          }
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("trigger-match=" + outArr.size());
        break;
      }
      case "functions": {
        // CommandFunction.fromLines over the real 1.21 command dispatcher (a recording copy that
        // notes every command string it parses and whether parseCommand would accept it), then
        // MacroFunction.instantiate for each given argument compound. Input [{lines, arguments}].
        com.mojang.brigadier.CommandDispatcher<net.minecraft.commands.CommandSourceStack> real = res.getCommands().getDispatcher();
        java.util.LinkedHashMap<String, Boolean> parsed = new java.util.LinkedHashMap<>();
        net.minecraft.commands.CommandSourceStack source = new net.minecraft.commands.CommandSourceStack(net.minecraft.commands.CommandSource.NULL,
            Vec3.ZERO, net.minecraft.world.phys.Vec2.ZERO, null, 2, "", net.minecraft.network.chat.CommonComponents.EMPTY, null, null);
        com.mojang.brigadier.CommandDispatcher<net.minecraft.commands.CommandSourceStack> recording = new com.mojang.brigadier.CommandDispatcher<>(real.getRoot()) {
          @Override
          public com.mojang.brigadier.ParseResults<net.minecraft.commands.CommandSourceStack> parse(com.mojang.brigadier.StringReader reader, net.minecraft.commands.CommandSourceStack s) {
            String text = reader.getString();
            com.mojang.brigadier.ParseResults<net.minecraft.commands.CommandSourceStack> r = super.parse(reader, s);
            boolean ok;
            try {
              Commands.validateParseResults(r);
              ok = com.mojang.brigadier.context.ContextChain.tryFlatten(r.getContext().build(text)).isPresent();
            } catch (Exception ex) { ok = false; }
            parsed.put(text.substring(reader.getCursor() <= text.length() ? 0 : 0), ok);
            return r;
          }
        };
        JsonArray outArr = new JsonArray();
        for (JsonElement e : JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray()) {
          JsonObject spec = e.getAsJsonObject();
          JsonObject r = new JsonObject();
          List<String> lines = new ArrayList<>();
          for (JsonElement l : spec.getAsJsonArray("lines")) lines.add(l.getAsString());
          try {
            Object fn = net.minecraft.commands.functions.CommandFunction.fromLines(ResourceLocation.parse("test:f"), recording, source, lines);
            r.addProperty("ok", true);
            java.util.function.Function<Object, String> input = action -> {
              try { Field f = net.minecraft.commands.execution.tasks.BuildContexts.class.getDeclaredField("commandInput"); f.setAccessible(true); return (String) f.get(action); }
              catch (Exception ex) { throw new RuntimeException(ex); }
            };
            if (fn instanceof net.minecraft.commands.functions.PlainTextFunction<?> plain) {
              r.addProperty("kind", "plain");
              JsonArray cmds = new JsonArray();
              for (Object action : plain.entries()) cmds.add(input.apply(action));
              r.add("commands", cmds);
            } else {
              r.addProperty("kind", "macro");
              Field pf = fn.getClass().getDeclaredField("parameters"); pf.setAccessible(true);
              JsonArray params = new JsonArray();
              for (Object p2 : (List<?>) pf.get(fn)) params.add((String) p2);
              r.add("parameters", params);
              Field ef = fn.getClass().getDeclaredField("entries"); ef.setAccessible(true);
              JsonArray entries = new JsonArray();
              for (Object entry : (List<?>) ef.get(fn)) {
                JsonObject o = new JsonObject();
                if (entry.getClass().getSimpleName().equals("PlainTextEntry")) {
                  Field cf = entry.getClass().getDeclaredField("compiledAction"); cf.setAccessible(true);
                  o.addProperty("plain", input.apply(cf.get(entry)));
                } else {
                  Field tf = entry.getClass().getDeclaredField("template"); tf.setAccessible(true);
                  net.minecraft.commands.functions.StringTemplate t = (net.minecraft.commands.functions.StringTemplate) tf.get(entry);
                  JsonArray seg = new JsonArray(); for (String x : t.segments()) seg.add(x); o.add("segments", seg);
                  JsonArray var = new JsonArray(); for (String x : t.variables()) var.add(x); o.add("variables", var);
                  Field ixf = entry.getClass().getDeclaredField("parameters"); ixf.setAccessible(true);
                  JsonArray idx = new JsonArray(); for (int x : (it.unimi.dsi.fastutil.ints.IntList) ixf.get(entry)) idx.add(x); o.add("indices", idx);
                }
                entries.add(o);
              }
              r.add("entries", entries);
              JsonArray instances = new JsonArray();
              if (spec.has("arguments")) for (JsonElement arg : spec.getAsJsonArray("arguments")) {
                JsonObject inst = new JsonObject();
                try {
                  CompoundTag args = arg.isJsonNull() ? null : net.minecraft.nbt.TagParser.parseTag(arg.getAsString());
                  Object f2 = ((net.minecraft.commands.functions.CommandFunction<net.minecraft.commands.CommandSourceStack>) fn).instantiate(args, recording);
                  JsonArray cmds = new JsonArray();
                  for (Object action : ((net.minecraft.commands.functions.InstantiatedFunction<?>) f2).entries()) cmds.add(input.apply(action));
                  inst.add("commands", cmds);
                } catch (net.minecraft.commands.FunctionInstantiationException ex) {
                  inst.addProperty("error", ex.messageComponent().getString());
                }
                instances.add(inst);
              }
              r.add("instances", instances);
            }
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("error", t.getClass().getSimpleName() + ": " + t.getMessage());
          }
          outArr.add(r);
        }
        JsonObject out = new JsonObject();
        out.add("results", outArr);
        JsonObject p2 = new JsonObject();
        for (var en : parsed.entrySet()) p2.addProperty(en.getKey(), en.getValue());
        out.add("parsed", p2);
        Files.writeString(Path.of(a[2]), GSON.toJson(out));
        System.out.println("functions=" + outArr.size());
        break;
      }
      case "registry-codec": {
        // How RegistryDataLoader reads one synchronized registry element (JsonParser.parseReader,
        // then the loading codec over RegistryOps) and how RegistrySynchronization writes it (the
        // network codec over RegistryOps<NbtOps>). Input: [{registry, text}]; output: {ok, nbt?|error}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        RegistryOps<JsonElement> jsonRegistryOps = RegistryOps.create(JsonOps.INSTANCE, access);
        for (JsonElement e : in) {
          JsonObject spec = e.getAsJsonObject();
          JsonObject r = new JsonObject();
          try {
            String registry = spec.get("registry").getAsString();
            RegistryDataLoader.RegistryData<?> loading = RegistryDataLoader.WORLDGEN_REGISTRIES.stream().filter(d -> d.key().location().toString().equals(registry)).findFirst().orElseThrow();
            RegistryDataLoader.RegistryData<?> network = RegistryDataLoader.SYNCHRONIZED_REGISTRIES.stream().filter(d -> d.key().location().toString().equals(registry)).findFirst().orElseThrow();
            JsonElement json = JsonParser.parseString(spec.get("text").getAsString());
            @SuppressWarnings("unchecked") Codec<Object> loadCodec = (Codec<Object>) loading.elementCodec();
            @SuppressWarnings("unchecked") Codec<Object> netCodec = (Codec<Object>) network.elementCodec();
            Object value = loadCodec.parse(jsonRegistryOps, json).getOrThrow(m -> new IllegalArgumentException(m));
            r.addProperty("ok", true);
            r.addProperty("nbt", tagHex(netCodec.encodeStart(nbtOps, value).getOrThrow(m -> new IllegalStateException(m))));
            // JsonObject keeps insertion order: the order the codec puts the fields in.
            r.add("json", netCodec.encodeStart(jsonRegistryOps, value).getOrThrow(m -> new IllegalStateException(m)));
          } catch (Throwable t) {
            r.addProperty("ok", false);
            r.addProperty("error", t.getClass().getSimpleName() + ": " + String.valueOf(t.getMessage()).replaceAll("[^\\x20-\\x7e]", "?"));
          }
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("registry-codec=" + outArr.size());
        break;
      }
      case "export-ids": {
        // The ids of the given registries, in registry order: {registry:[ids]}. Arguments: out, registry...
        JsonObject all = new JsonObject();
        for (int index = 2; index < a.length; index++) {
          ResourceKey<? extends Registry<?>> key = ResourceKey.createRegistryKey(ResourceLocation.parse(a[index]));
          Registry<?> registry = access.registry(key).orElseGet(() -> (Registry) BuiltInRegistries.REGISTRY.get(key.location()));
          JsonArray ids = new JsonArray();
          for (Object value : registry) ids.add(((Registry<Object>) registry).getKey(value).toString());
          all.add(a[index], ids);
        }
        JsonArray simple = new JsonArray();
        for (net.minecraft.core.particles.ParticleType<?> type : BuiltInRegistries.PARTICLE_TYPE) {
          if (type instanceof net.minecraft.core.particles.SimpleParticleType) simple.add(BuiltInRegistries.PARTICLE_TYPE.getKey(type).toString());
        }
        all.add("simple_particle_type", simple);
        Files.writeString(Path.of(a[1]), GSON.toJson(all));
        break;
      }
      case "export-data": {
        // Every shipped JSON file of the vanilla data pack under the given directories:
        // {dir:{"ns:path":text}}. Arguments: out, dir...
        PackRepository repo = ServerPacksSource.createVanillaTrustedRepository();
        repo.reload();
        List<PackResources> packs = repo.getAvailablePacks().stream().filter(p -> p.getId().equals("vanilla")).map(Pack::open).toList();
        MultiPackResourceManager manager = new MultiPackResourceManager(PackType.SERVER_DATA, packs);
        JsonObject all = new JsonObject();
        for (int index = 2; index < a.length; index++) {
          net.minecraft.resources.FileToIdConverter converter = net.minecraft.resources.FileToIdConverter.json(a[index]);
          JsonObject files = new JsonObject();
          for (Map.Entry<ResourceLocation, Resource> entry : converter.listMatchingResources(manager).entrySet()) {
            String text;
            try (java.io.InputStream stream = entry.getValue().open()) { text = new String(stream.readAllBytes(), StandardCharsets.UTF_8); }
            files.addProperty(converter.fileToId(entry.getKey()).toString(), text);
          }
          all.add(a[index], files);
        }
        Files.writeString(Path.of(a[1]), GSON.toJson(all));
        break;
      }
      case "export-tags": {
        // Every shipped `tags/**` JSON of the vanilla data pack, by directory: {dir:{"ns:path":text}}.
        PackRepository repo = ServerPacksSource.createVanillaTrustedRepository();
        repo.reload();
        List<PackResources> packs = repo.getAvailablePacks().stream().filter(p -> p.getId().equals("vanilla")).map(Pack::open).toList();
        MultiPackResourceManager manager = new MultiPackResourceManager(PackType.SERVER_DATA, packs);
        JsonObject all = new JsonObject();
        net.minecraft.resources.FileToIdConverter converter = net.minecraft.resources.FileToIdConverter.json("tags");
        TreeMap<String, TreeMap<String, String>> byDirectory = new TreeMap<>();
        for (Map.Entry<ResourceLocation, Resource> entry : converter.listMatchingResources(manager).entrySet()) {
          String id = converter.fileToId(entry.getKey()).getPath();
          int slash = id.indexOf('/');
          if (slash < 0) continue;
          String text;
          try (java.io.InputStream stream = entry.getValue().open()) { text = new String(stream.readAllBytes(), StandardCharsets.UTF_8); }
          byDirectory.computeIfAbsent(id.substring(0, slash), k -> new TreeMap<>()).put(entry.getKey().getNamespace() + ":" + id.substring(slash + 1), text);
        }
        for (Map.Entry<String, TreeMap<String, String>> directory : byDirectory.entrySet()) {
          JsonObject files = new JsonObject();
          for (Map.Entry<String, String> file : directory.getValue().entrySet()) files.addProperty(file.getKey(), file.getValue());
          all.add(directory.getKey(), files);
        }
        Files.writeString(Path.of(a[1]), GSON.toJson(all));
        break;
      }
      case "packs": {
        // The original PackRepository over a world `datapacks` folder prepared on disk.
        // Input: JSON array of {dir, steps:[{op:"select",ids}|{op:"add",id}|{op:"remove",id}|{op:"reload"}]};
        // output per case: the discovered packs and the selection after every step.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject scenario = e.getAsJsonObject();
          net.minecraft.world.level.validation.DirectoryValidator validator = new net.minecraft.world.level.validation.DirectoryValidator(p -> true);
          PackRepository repository = new PackRepository(
              new net.minecraft.server.packs.repository.ServerPacksSource(validator),
              new net.minecraft.server.packs.repository.FolderRepositorySource(Path.of(scenario.get("dir").getAsString()), PackType.SERVER_DATA, net.minecraft.server.packs.repository.PackSource.WORLD, validator));
          repository.reload();
          JsonObject result = new JsonObject();
          JsonArray available = new JsonArray();
          for (Pack pack : repository.getAvailablePacks()) {
            JsonObject j = new JsonObject();
            j.addProperty("id", pack.getId());
            j.addProperty("compatibility", pack.getCompatibility().name());
            j.addProperty("description", net.minecraft.network.chat.Component.Serializer.toJson(pack.getDescription(), access));
            j.addProperty("title", net.minecraft.network.chat.Component.Serializer.toJson(pack.getTitle(), access));
            JsonArray features = new JsonArray();
            new TreeSet<>(net.minecraft.world.flag.FeatureFlags.REGISTRY.toNames(pack.getRequestedFeatures()).stream().map(Object::toString).toList()).forEach(features::add);
            j.add("features", features);
            j.addProperty("required", pack.isRequired());
            j.addProperty("fixed", pack.isFixedPosition());
            j.addProperty("position", pack.getDefaultPosition().name());
            j.addProperty("auto", pack.getPackSource().shouldAddAutomatically());
            available.add(j);
          }
          result.add("available", available);
          JsonArray selectedAfter = new JsonArray();
          for (String id : repository.getSelectedIds()) selectedAfter.add(id);
          result.add("selected", selectedAfter);
          JsonArray steps = new JsonArray();
          for (JsonElement stepElement : scenario.getAsJsonArray("steps")) {
            JsonObject step = stepElement.getAsJsonObject();
            JsonObject r = new JsonObject();
            switch (step.get("op").getAsString()) {
              case "select": { List<String> ids = new ArrayList<>(); for (JsonElement id : step.getAsJsonArray("ids")) ids.add(id.getAsString()); repository.setSelected(ids); break; }
              case "add": r.addProperty("ret", repository.addPack(step.get("id").getAsString())); break;
              case "remove": r.addProperty("ret", repository.removePack(step.get("id").getAsString())); break;
              case "reload": repository.reload(); break;
              default: throw new IllegalArgumentException(step.get("op").getAsString());
            }
            JsonArray selected = new JsonArray();
            for (Pack pack : repository.getSelectedPacks()) selected.add(pack.getId());
            r.add("selected", selected);
            JsonArray features = new JsonArray();
            new TreeSet<>(net.minecraft.world.flag.FeatureFlags.REGISTRY.toNames(repository.getRequestedFeatureFlags()).stream().map(Object::toString).toList()).forEach(features::add);
            r.add("features", features);
            steps.add(r);
          }
          result.add("steps", steps);
          outArr.add(result);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("packs=" + in.size());
        break;
      }
      case "world-data-config": {
        // WorldDataConfiguration.CODEC over NbtOps as LevelStorageSource.readDataConfig reads it
        // (a failure is DEFAULT) and as PrimaryLevelData writes it. Input: JSON array of SNBT
        // compounds; every one and its one-step mutants are decoded. Output rows: {payload, encoded}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        LinkedHashMap<String, Tag> payloads = new LinkedHashMap<>();
        for (JsonElement e : in) {
          Tag base = new TagParser(new com.mojang.brigadier.StringReader(e.getAsString())).readValue();
          payloads.putIfAbsent(tagHex(base), base);
          for (Tag mutant : nbtMutants(base)) payloads.putIfAbsent(tagHex(mutant), mutant);
        }
        JsonArray outArr = new JsonArray();
        for (Map.Entry<String, Tag> payload : payloads.entrySet()) {
          net.minecraft.world.level.WorldDataConfiguration config = net.minecraft.world.level.WorldDataConfiguration.CODEC
              .parse(NbtOps.INSTANCE, payload.getValue()).resultOrPartial(m -> {}).orElse(net.minecraft.world.level.WorldDataConfiguration.DEFAULT);
          Tag encoded = net.minecraft.world.level.WorldDataConfiguration.CODEC.encodeStart(NbtOps.INSTANCE, config).getOrThrow(m -> new IllegalStateException(m));
          JsonObject r = new JsonObject();
          r.addProperty("payload", payload.getKey());
          r.addProperty("encoded", tagHex(encoded));
          outArr.add(r);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("world-data-config=" + outArr.size());
        break;
      }
      case "bossbar": {
        // CustomBossEvents / CustomBossEvent / ServerBossEvent with stub players. Input: [{steps}].
        // Each step answers with the frames sent to players (in send order) and the state asked for.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          net.minecraft.server.bossevents.CustomBossEvents events = new net.minecraft.server.bossevents.CustomBossEvents();
          Map<String, Object> players = new LinkedHashMap<>();
          nextBossId = 1;
          CompoundTag lastSave = new CompoundTag();
          JsonArray results = new JsonArray();
          for (JsonElement stepElement : e.getAsJsonObject().getAsJsonArray("steps")) {
            JsonObject step = stepElement.getAsJsonObject();
            JsonObject r = new JsonObject();
            bossSent.clear();
            try {
              String op = step.get("op").getAsString();
              net.minecraft.server.bossevents.CustomBossEvent event = step.has("id") && !op.equals("create") && !op.equals("load") ? events.get(ResourceLocation.parse(step.get("id").getAsString())) : null;
              if (step.has("player") && !players.containsKey(step.get("player").getAsString())) {
                players.put(step.get("player").getAsString(), makeBossPlayer(step.get("player").getAsString(), java.util.UUID.fromString(step.get("uuid").getAsString())));
              }
              switch (op) {
                case "create": event = events.create(ResourceLocation.parse(step.get("id").getAsString()), parseComponent(step.get("name"))); r.add("state", bossState(event)); break;
                case "remove": events.remove(event); break;
                case "set_name": event.setName(parseComponent(step.get("name"))); break;
                case "set_value": event.setValue(step.get("value").getAsInt()); r.add("state", bossState(event)); break;
                case "set_max": event.setMax(step.get("value").getAsInt()); r.add("state", bossState(event)); break;
                case "set_progress": event.setProgress(Float.intBitsToFloat(step.get("bits").getAsInt())); break;
                case "set_color": event.setColor(net.minecraft.world.BossEvent.BossBarColor.byName(step.get("value").getAsString())); break;
                case "set_overlay": event.setOverlay(net.minecraft.world.BossEvent.BossBarOverlay.byName(step.get("value").getAsString())); break;
                case "set_darken": event.setDarkenScreen(step.get("value").getAsBoolean()); break;
                case "set_music": event.setPlayBossMusic(step.get("value").getAsBoolean()); break;
                case "set_fog": event.setCreateWorldFog(step.get("value").getAsBoolean()); break;
                case "set_visible": event.setVisible(step.get("value").getAsBoolean()); break;
                case "add_player": event.addPlayer((net.minecraft.server.level.ServerPlayer) players.get(step.get("player").getAsString())); break;
                case "remove_player": event.removePlayer((net.minecraft.server.level.ServerPlayer) players.get(step.get("player").getAsString())); break;
                case "remove_all": event.removeAllPlayers(); break;
                case "add_offline": event.addOfflinePlayer(java.util.UUID.fromString(step.get("uuid").getAsString())); break;
                case "set_players": {
                  for (JsonElement p : step.getAsJsonArray("players")) {
                    String who = p.getAsString();
                    if (!players.containsKey(who)) players.put(who, makeBossPlayer(who, java.util.UUID.fromString(step.getAsJsonObject("uuids").get(who).getAsString())));
                  }
                  List<net.minecraft.server.level.ServerPlayer> list = new ArrayList<>();
                  for (JsonElement p : step.getAsJsonArray("players")) list.add((net.minecraft.server.level.ServerPlayer) players.get(p.getAsString()));
                  r.addProperty("changed", event.setPlayers(list));
                  break;
                }
                case "connect": events.onPlayerConnect((net.minecraft.server.level.ServerPlayer) players.get(step.get("player").getAsString())); break;
                case "disconnect": events.onPlayerDisconnect((net.minecraft.server.level.ServerPlayer) players.get(step.get("player").getAsString())); break;
                case "state": r.add("state", bossState(event)); break;
                case "ids": { JsonArray ids = new JsonArray(); for (ResourceLocation id : events.getIds()) ids.add(id.toString()); r.add("ids", ids); break; }
                case "save": {
                  lastSave = events.save(access);
                  r.addProperty("nbt", tagHex(lastSave));
                  break;
                }
                case "load": {
                  // Loads the most recent `save` (or an SNBT compound) into the current events.
                  CompoundTag tag = step.has("snbt")
                      ? (CompoundTag) renameWrap(new TagParser(new com.mojang.brigadier.StringReader(step.get("snbt").getAsString())).readValue())
                      : lastSave;
                  events.load(tag, access);
                  break;
                }
                case "packet": {
                  net.minecraft.world.BossEvent source = event;
                  net.minecraft.network.protocol.game.ClientboundBossEventPacket packet = switch (step.get("kind").getAsString()) {
                    case "add" -> net.minecraft.network.protocol.game.ClientboundBossEventPacket.createAddPacket(source);
                    case "remove" -> net.minecraft.network.protocol.game.ClientboundBossEventPacket.createRemovePacket(source.getId());
                    case "progress" -> net.minecraft.network.protocol.game.ClientboundBossEventPacket.createUpdateProgressPacket(source);
                    case "name" -> net.minecraft.network.protocol.game.ClientboundBossEventPacket.createUpdateNamePacket(source);
                    case "style" -> net.minecraft.network.protocol.game.ClientboundBossEventPacket.createUpdateStylePacket(source);
                    default -> net.minecraft.network.protocol.game.ClientboundBossEventPacket.createUpdatePropertiesPacket(source);
                  };
                  // The id is random; report the frame with it masked by its position (id bytes 1..16).
                  r.addProperty("frame", frame(packet));
                  r.addProperty("event_id", source.getId().toString());
                  break;
                }
                default: throw new IllegalArgumentException(op);
              }
            } catch (Throwable t) {
              Throwable cause = t instanceof java.lang.reflect.InvocationTargetException ite ? ite.getCause() : t;
              r.addProperty("error", cause.getClass().getSimpleName());
            }
            JsonArray sent = new JsonArray();
            for (String[] frame : bossSent) { JsonObject f = new JsonObject(); f.addProperty("player", frame[0]); f.addProperty("frame", frame[1]); sent.add(f); }
            r.add("sent", sent);
            results.add(r);
          }
          outArr.add(results);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("bossbar=" + in.size());
        break;
      }
      case "timer-queue": {
        // TimerQueue<MinecraftServer> with TimerCallbacks.SERVER_CALLBACKS, loaded the way
        // PrimaryLevelData does (Dynamic.get("ScheduledEvents").asStream()). Input: [{steps}].
        makeTimerStubs();
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          net.minecraft.world.level.timers.TimerQueue<net.minecraft.server.MinecraftServer> queue =
              new net.minecraft.world.level.timers.TimerQueue<>(net.minecraft.world.level.timers.TimerCallbacks.SERVER_CALLBACKS);
          JsonArray results = new JsonArray();
          net.minecraft.nbt.ListTag lastStore = new net.minecraft.nbt.ListTag();
          for (JsonElement stepElement : e.getAsJsonObject().getAsJsonArray("steps")) {
            JsonObject step = stepElement.getAsJsonObject();
            JsonObject r = new JsonObject();
            timerFired.clear();
            try {
              switch (step.get("op").getAsString()) {
                case "load": {
                  CompoundTag wrapper = new CompoundTag();
                  wrapper.put("ScheduledEvents", renameWrap(new TagParser(new com.mojang.brigadier.StringReader(step.get("snbt").getAsString())).readValue()));
                  queue = new net.minecraft.world.level.timers.TimerQueue<>(net.minecraft.world.level.timers.TimerCallbacks.SERVER_CALLBACKS,
                      new com.mojang.serialization.Dynamic<>(NbtOps.INSTANCE, wrapper).get("ScheduledEvents").asStream());
                  break;
                }
                case "schedule": {
                  ResourceLocation id = ResourceLocation.parse(step.get("id").getAsString());
                  net.minecraft.world.level.timers.TimerCallback<net.minecraft.server.MinecraftServer> callback = step.get("kind").getAsString().equals("function")
                      ? new net.minecraft.world.level.timers.FunctionCallback(id) : new net.minecraft.world.level.timers.FunctionTagCallback(id);
                  queue.schedule(step.get("name").getAsString(), step.get("time").getAsLong(), callback);
                  break;
                }
                case "remove": r.addProperty("removed", queue.remove(step.get("name").getAsString())); break;
                case "ids": { JsonArray ids = new JsonArray(); for (String id : queue.getEventsIds()) ids.add(id); r.add("ids", ids); break; }
                case "store": lastStore = queue.store(); r.addProperty("nbt", tagHex(lastStore)); break;
                case "reload": {
                  CompoundTag wrapper = new CompoundTag();
                  wrapper.put("ScheduledEvents", lastStore);
                  queue = new net.minecraft.world.level.timers.TimerQueue<>(net.minecraft.world.level.timers.TimerCallbacks.SERVER_CALLBACKS,
                      new com.mojang.serialization.Dynamic<>(NbtOps.INSTANCE, wrapper).get("ScheduledEvents").asStream());
                  break;
                }
                case "tick": queue.tick((net.minecraft.server.MinecraftServer) timerServer, step.get("time").getAsLong()); break;
                default: throw new IllegalArgumentException(step.get("op").getAsString());
              }
            } catch (Throwable t) {
              Throwable cause = t instanceof java.lang.reflect.InvocationTargetException ite ? ite.getCause() : t;
              r.addProperty("error", cause.getClass().getSimpleName());
              r.addProperty("where", cause.getStackTrace().length > 0 ? cause.getStackTrace()[0].toString() : "");
            }
            JsonArray fired = new JsonArray();
            for (String f : timerFired) fired.add(f);
            r.add("fired", fired);
            results.add(r);
          }
          outArr.add(results);
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("timer-queue=" + in.size());
        break;
      }
      case "dragon-fight": {
        // EndDragonFight.Data.CODEC over NbtOps (the DragonFight member of level.dat), and the
        // gateway order the constructor draws from the world seed. Input: [{op:"data", snbt} |
        // {op:"mutants", snbt} | {op:"gateways", seed}]; "mutants" expands to the base and every
        // one-step mutant. Output rows: {payload, ok, fields?, encoded?} / {gateways}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject spec = e.getAsJsonObject();
          String op = spec.get("op").getAsString();
          if (op.equals("gateways")) {
            JsonObject r = new JsonObject();
            it.unimi.dsi.fastutil.objects.ObjectArrayList<Integer> list = new it.unimi.dsi.fastutil.objects.ObjectArrayList<>(
                com.google.common.collect.ContiguousSet.create(com.google.common.collect.Range.closedOpen(0, 20), com.google.common.collect.DiscreteDomain.integers()));
            net.minecraft.Util.shuffle(list, net.minecraft.util.RandomSource.create(spec.get("seed").getAsLong()));
            JsonArray order = new JsonArray();
            for (Integer g : list) order.add(g);
            r.addProperty("seed", spec.get("seed").getAsLong());
            r.add("gateways", order);
            outArr.add(r);
            continue;
          }
          Tag base = renameWrap(new TagParser(new com.mojang.brigadier.StringReader(spec.get("snbt").getAsString())).readValue());
          LinkedHashMap<String, Tag> payloads = new LinkedHashMap<>();
          payloads.put(tagHex(base), base);
          if (op.equals("mutants")) for (Tag mutant : nbtMutants(base)) payloads.putIfAbsent(tagHex(mutant), mutant);
          for (Map.Entry<String, Tag> payload : payloads.entrySet()) {
            JsonObject r = new JsonObject();
            r.addProperty("payload", payload.getKey());
            try {
              net.minecraft.world.level.dimension.end.EndDragonFight.Data data =
                  net.minecraft.world.level.dimension.end.EndDragonFight.Data.CODEC.parse(NbtOps.INSTANCE, payload.getValue()).getOrThrow(m -> new IllegalArgumentException(m));
              r.addProperty("ok", true);
              JsonObject f = new JsonObject();
              f.addProperty("needs_state_scanning", data.needsStateScanning());
              f.addProperty("dragon_killed", data.dragonKilled());
              f.addProperty("previously_killed", data.previouslyKilled());
              f.addProperty("is_respawning", data.isRespawning());
              f.addProperty("dragon", data.dragonUUID().map(java.util.UUID::toString).orElse(null));
              if (data.exitPortalLocation().isPresent()) { JsonArray p = new JsonArray(); BlockPos b = data.exitPortalLocation().get(); p.add(b.getX()); p.add(b.getY()); p.add(b.getZ()); f.add("exit", p); }
              if (data.gateways().isPresent()) { JsonArray g = new JsonArray(); for (int v : data.gateways().get()) g.add(v); f.add("gateways", g); }
              r.add("fields", f);
              r.addProperty("encoded", tagHex(net.minecraft.world.level.dimension.end.EndDragonFight.Data.CODEC.encodeStart(NbtOps.INSTANCE, data).getOrThrow(m -> new IllegalStateException(m))));
            } catch (Throwable t) {
              r.addProperty("ok", false);
              r.addProperty("error", t.getClass().getSimpleName());
            }
            outArr.add(r);
          }
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("dragon-fight=" + outArr.size());
        break;
      }
      case "bossbar-mutants": {
        // One-step mutants of a saved CustomBossEvent, loaded by the original. Input:
        // [{id, bases:[snbt]}]. Output rows: {payload, ok, error?, state?, nbt?}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        for (JsonElement e : in) {
          JsonObject spec = e.getAsJsonObject();
          String id = spec.get("id").getAsString();
          LinkedHashMap<String, Tag> payloads = new LinkedHashMap<>();
          for (JsonElement base : spec.getAsJsonArray("bases")) {
            Tag tag = renameWrap(new TagParser(new com.mojang.brigadier.StringReader(base.getAsString())).readValue());
            payloads.putIfAbsent(tagHex(tag), tag);
            for (Tag mutant : nbtMutants(tag)) payloads.putIfAbsent(tagHex(mutant), mutant);
          }
          for (Map.Entry<String, Tag> payload : payloads.entrySet()) {
            JsonObject r = new JsonObject();
            r.addProperty("id", id);
            r.addProperty("payload", payload.getKey());
            try {
              net.minecraft.server.bossevents.CustomBossEvents events = new net.minecraft.server.bossevents.CustomBossEvents();
              CompoundTag wrapper = new CompoundTag();
              wrapper.put(id, payload.getValue());
              events.load(wrapper, access);
              r.addProperty("ok", true);
              r.add("state", bossState(events.get(ResourceLocation.parse(id))));
              r.addProperty("nbt", tagHex(events.save(access)));
            } catch (Throwable t) {
              r.addProperty("ok", false);
              r.addProperty("error", t.getClass().getSimpleName());
            }
            outArr.add(r);
          }
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(outArr));
        System.out.println("bossbar-mutants=" + outArr.size());
        break;
      }
      case "advancement-progress": {
        // PlayerAdvancements' progress file codec (DataFixTypes.ADVANCEMENTS.wrapCodec over the Data
        // map codec), then AdvancementProgress.update(requirements) as PlayerAdvancements does.
        // Input: [{text, requirements:{id:[[criterion,..],..]}}]; output rows: {ok, json?, done?}.
        JsonArray in = JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray();
        JsonArray outArr = new JsonArray();
        Class<?> dataClass = Class.forName("net.minecraft.server.PlayerAdvancements$Data");
        Field codecField = dataClass.getDeclaredField("CODEC");
        codecField.setAccessible(true);
        @SuppressWarnings("unchecked")
        Codec<Object> dataCodec = (Codec<Object>) codecField.get(null);
        Codec<Object> wrapped = net.minecraft.util.datafix.DataFixTypes.ADVANCEMENTS.wrapCodec(dataCodec, net.minecraft.util.datafix.DataFixers.getDataFixer(), 1343);
        Method mapAccessor = dataClass.getDeclaredMethod("map");
        mapAccessor.setAccessible(true);
        for (JsonElement e : in) {
          JsonObject spec = e.getAsJsonObject();
          JsonObject r = new JsonObject();
          try {
            com.google.gson.stream.JsonReader reader = new com.google.gson.stream.JsonReader(new java.io.StringReader(spec.get("text").getAsString()));
            reader.setLenient(false);
            JsonElement parsed = com.google.gson.internal.Streams.parse(reader);
            // The version DataFixTypes.wrapCodec reads (default 1343); older files are data-fixed.
            r.addProperty("version", JsonOps.INSTANCE.get(parsed, "DataVersion").flatMap(JsonOps.INSTANCE::getNumberValue).map(Number::intValue).result().orElse(1343));
            Object data = wrapped.parse(JsonOps.INSTANCE, parsed).getOrThrow(m -> new IllegalArgumentException(m));
            @SuppressWarnings("unchecked")
            Map<ResourceLocation, net.minecraft.advancements.AdvancementProgress> map = (Map<ResourceLocation, net.minecraft.advancements.AdvancementProgress>) mapAccessor.invoke(data);
            JsonObject requirements = spec.getAsJsonObject("requirements");
            LinkedHashMap<ResourceLocation, net.minecraft.advancements.AdvancementProgress> kept = new LinkedHashMap<>();
            for (Map.Entry<ResourceLocation, net.minecraft.advancements.AdvancementProgress> entry : map.entrySet()) {
              String id = entry.getKey().toString();
              if (!requirements.has(id)) continue;
              List<List<String>> lists = new ArrayList<>();
              for (JsonElement group : requirements.getAsJsonArray(id)) {
                List<String> names = new ArrayList<>();
                for (JsonElement n : group.getAsJsonArray()) names.add(n.getAsString());
                lists.add(names);
              }
              entry.getValue().update(new net.minecraft.advancements.AdvancementRequirements(lists));
              if (entry.getValue().hasProgress()) kept.put(entry.getKey(), entry.getValue());
            }
            java.lang.reflect.Constructor<?> dataConstructor = dataClass.getDeclaredConstructors()[0];
            dataConstructor.setAccessible(true);
            Object asData = dataConstructor.newInstance(kept);
            JsonElement encoded = wrapped.encodeStart(JsonOps.INSTANCE, asData).getOrThrow(m -> new IllegalStateException(m));
            r.addProperty("ok", true);
            r.add("json", encoded);
            JsonObject done = new JsonObject();
            for (Map.Entry<ResourceLocation, net.minecraft.advancements.AdvancementProgress> entry : map.entrySet()) done.addProperty(entry.getKey().toString(), entry.getValue().isDone());
            r.add("done", done);
          } catch (Throwable t) {
            r.addProperty("ok", false);
            Throwable cause = t instanceof java.lang.reflect.InvocationTargetException ite ? ite.getCause() : t;
            r.addProperty("error", cause.getClass().getSimpleName() + ": " + cause.getMessage());
          }
          outArr.add(r);
        }
        // Error messages can echo input that holds a lone surrogate, which UTF-8 cannot write:
        // escape every non-ASCII character (they only occur inside JSON strings).
        StringBuilder ascii = new StringBuilder();
        for (char ch : GSON.toJson(outArr).toCharArray()) {
          if (ch > 126) ascii.append(String.format("\\u%04x", (int) ch)); else ascii.append(ch);
        }
        Files.writeString(Path.of(a[2]), ascii.toString());
        System.out.println("advancement-progress=" + in.size());
        break;
      }
      case "export-facts": {
        Files.writeString(Path.of(a[1]), GSON.toJson(exportFacts()));
        break;
      }
      default: throw new IllegalArgumentException(a[0]);
    }
  }
}
