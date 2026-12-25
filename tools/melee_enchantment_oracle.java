// SPDX-License-Identifier: GPL-2.0-only
import com.google.gson.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.core.Holder;
import net.minecraft.core.registries.*;
import net.minecraft.resources.*;
import net.minecraft.server.level.*;
import net.minecraft.server.players.PlayerList;
import net.minecraft.util.RandomSource;
import net.minecraft.world.damagesource.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.*;
import net.minecraft.world.item.enchantment.*;
import net.minecraft.world.level.*;
import net.minecraft.world.phys.Vec3;

/**
 * Local differential oracle for the enchantments of a melee hit (issue #49).
 *
 * Runs the UNCHANGED original EnchantmentHelper, Player.attack, MaceItem and
 * Player.causeFallDamage on the real ServerPlayers and the stub level of effect_trace_oracle.
 *
 *   effects IN OUT      the effect components of every vanilla enchantment
 *   protection IN OUT   getDamageProtection and isImmuneToDamage of worn equipment, all types
 *   weapon IN OUT       the value modifiers of a weapon and the bonus of a mace
 *   attack IN OUT       one Player.attack between two players, with a third one near them
 *   fall IN OUT         one Player.causeFallDamage with an impulse
 */
public class melee_enchantment_oracle {
  static final List<EquipmentSlot> SLOTS = Arrays.asList(EquipmentSlot.values()).subList(0, 6);

  static int bits(float v) { return effect_trace_oracle.bits(v); }
  static String bits(double v) { return effect_trace_oracle.bits(v); }

  /** ["iron_sword", {"sharpness": 5}] */
  static ItemStack stack(JsonElement e) {
    if (e == null) return ItemStack.EMPTY;
    JsonArray a = e.getAsJsonArray();
    JsonObject o = new JsonObject();
    o.addProperty("id", "minecraft:" + a.get(0).getAsString());
    ItemStack s = loot_oracle.stack(o);
    for (Map.Entry<String, JsonElement> n : a.get(1).getAsJsonObject().entrySet()) {
      Holder<Enchantment> h = loot_oracle.access.registryOrThrow(Registries.ENCHANTMENT).getHolderOrThrow(ResourceKey.create(Registries.ENCHANTMENT, ResourceLocation.withDefaultNamespace(n.getKey())));
      s.enchant(h, n.getValue().getAsInt());
    }
    return s;
  }

  static ServerPlayer player(String name, JsonObject in) throws Throwable {
    ServerPlayer p = effect_trace_oracle.makePlayer(name);
    p.getAttribute(Attributes.MAX_HEALTH).setBaseValue(1000.0);
    if (in.has("equipment")) for (Map.Entry<String, JsonElement> e : in.getAsJsonObject("equipment").entrySet()) p.setItemSlot(EquipmentSlot.byName(e.getKey()), stack(e.getValue()));
    Method update = LivingEntity.class.getDeclaredMethod("detectEquipmentUpdates");
    update.setAccessible(true);
    update.invoke(p);
    p.setHealth(1000.0F);
    if (in.has("at")) { JsonArray at = in.getAsJsonArray("at"); p.setPos(at.get(0).getAsDouble(), at.get(1).getAsDouble(), at.get(2).getAsDouble()); }
    p.setOnGround(!in.has("ground") || in.get("ground").getAsBoolean());
    p.setDeltaMovement(Vec3.ZERO);
    if (in.has("fall")) p.fallDistance = in.get("fall").getAsFloat();
    if (in.has("creative")) p.gameMode.changeGameModeForPlayer(GameType.CREATIVE);
    return p;
  }

  static void seed(Entity e, long seed) throws Throwable { effect_trace_oracle.put(Entity.class, "random", e, RandomSource.create(seed)); }

  static JsonElement impulse(ServerPlayer p) throws Throwable {
    Vec3 at = p.currentImpulseImpactPos;
    return effect_trace_oracle.array(at == null ? JsonNull.INSTANCE : new JsonPrimitive(bits(at.y)), p.isIgnoringFallDamageFromCurrentImpulse(),
      (Integer) effect_trace_oracle.get(Player.class, "currentImpulseContextResetGraceTime", p), (Boolean) effect_trace_oracle.get(ServerPlayer.class, "spawnExtraParticlesOnFall", p));
  }

  // ---------------------------------------------------------------- values
  static JsonElement effects(JsonObject in) {
    JsonObject out = new JsonObject();
    for (Holder<Enchantment> enchantment : loot_oracle.access.registryOrThrow(Registries.ENCHANTMENT).holders().sorted(Comparator.comparing(effect_trace_oracle::key)).toList()) {
      JsonArray components = new JsonArray();
      enchantment.value().effects().keySet().stream().map(type -> BuiltInRegistries.ENCHANTMENT_EFFECT_COMPONENT_TYPE.getKey(type).toString()).sorted().forEach(components::add);
      out.add(effect_trace_oracle.key(enchantment), components);
    }
    return out;
  }

  static JsonElement protection(JsonObject in) throws Throwable {
    ServerPlayer p = player("Victim", in);
    JsonArray out = new JsonArray();
    for (Holder<DamageType> type : loot_oracle.access.registryOrThrow(Registries.DAMAGE_TYPE).holders().sorted(Comparator.comparing(effect_trace_oracle::key)).toList()) {
      DamageSource source = new DamageSource(type);
      out.add(effect_trace_oracle.array(effect_trace_oracle.key(type), bits(EnchantmentHelper.getDamageProtection(effect_trace_oracle.level, p, source)), EnchantmentHelper.isImmuneToDamage(effect_trace_oracle.level, p, source)));
    }
    return out;
  }

  static JsonElement weapon(JsonObject in) throws Throwable {
    ServerLevel level = effect_trace_oracle.level;
    ItemStack weapon = stack(in.get("weapon"));
    ServerPlayer attacker = effect_trace_oracle.makePlayer("Attacker");
    attacker.setItemSlot(EquipmentSlot.MAINHAND, weapon);
    DamageSource source = effect_trace_oracle.source("minecraft:player_attack", attacker);
    JsonArray out = new JsonArray();
    for (JsonElement type : in.getAsJsonArray("victims")) {
      Entity victim;
      if (type.getAsString().equals("minecraft:player")) victim = effect_trace_oracle.makePlayer("Victim");
      else {
        JsonObject o = new JsonObject();
        o.add("type", type);
        victim = loot_oracle.entity(o);
      }
      JsonArray smash = new JsonArray();
      for (JsonElement fall : in.getAsJsonArray("falls")) {
        attacker.fallDistance = fall.getAsFloat();
        smash.add(bits(Items.MACE.getAttackDamageBonus(victim, 1.0F, source)));
      }
      out.add(effect_trace_oracle.array(bits(EnchantmentHelper.modifyDamage(level, weapon, victim, source, 6.0F)), bits(EnchantmentHelper.modifyFallBasedDamage(level, weapon, victim, source, 0.0F)),
        bits(EnchantmentHelper.modifyKnockback(level, weapon, victim, source, 0.3F)), bits(EnchantmentHelper.modifyArmorEffectiveness(level, weapon, victim, source, 0.7F)), smash));
    }
    return out;
  }

  // ---------------------------------------------------------------- hits and falls
  static JsonObject state(ServerPlayer p) throws Throwable {
    JsonObject o = new JsonObject();
    o.addProperty("health", bits(p.getHealth()));
    Vec3 v = p.getDeltaMovement();
    o.add("velocity", effect_trace_oracle.array(bits(v.x), bits(v.y), bits(v.z)));
    o.addProperty("fire", p.getRemainingFireTicks());
    o.addProperty("fall", bits(p.fallDistance));
    o.addProperty("exhaustion", bits(p.getFoodData().getExhaustionLevel()));
    JsonArray damage = new JsonArray();
    for (EquipmentSlot slot : SLOTS) damage.add(p.getItemBySlot(slot).isEmpty() ? -1 : p.getItemBySlot(slot).getDamageValue());
    o.add("damage", damage);
    o.add("impulse", impulse(p));
    o.addProperty("next", Long.toString(p.getRandom().nextLong()));
    return o;
  }

  static JsonElement attack(JsonObject in) throws Throwable {
    effect_trace_oracle.rules = new GameRules();
    ServerPlayer[] players = {player("Attacker", in.getAsJsonObject("attacker")), player("Victim", in.getAsJsonObject("victim")), player("Bystander", in.getAsJsonObject("bystander"))};
    long seed = in.get("seed").getAsLong();
    for (int i = 0; i < 3; i++) seed(players[i], seed + 1 + i);
    effect_trace_oracle.put(Level.class, "random", effect_trace_oracle.level, RandomSource.create(seed));
    effect_trace_oracle.others.clear();
    effect_trace_oracle.others.addAll(List.of(players));
    effect_trace_oracle.put(LivingEntity.class, "attackStrengthTicker", players[0], in.get("ticker").getAsInt());
    if (in.has("impulse")) { players[0].currentImpulseImpactPos = new Vec3(0, in.get("impulse").getAsDouble(), 0); players[0].setIgnoreFallDamageFromCurrentImpulse(true); }
    effect_trace_oracle.watched = players[0];
    effect_trace_oracle.events = new JsonArray();
    players[0].attack(players[1]);
    JsonObject out = new JsonObject();
    JsonArray states = new JsonArray();
    for (ServerPlayer p : players) states.add(state(p));
    out.add("players", states);
    JsonArray sounds = new JsonArray();
    for (JsonElement e : effect_trace_oracle.events) if (e.getAsJsonArray().get(0).getAsString().equals("sound")) sounds.add(e.getAsJsonArray().get(1));
    out.add("sounds", sounds);
    out.addProperty("next", Long.toString(effect_trace_oracle.level.getRandom().nextLong()));
    effect_trace_oracle.watched = null;
    effect_trace_oracle.others.clear();
    return out;
  }

  static JsonElement fall(JsonObject in) throws Throwable {
    effect_trace_oracle.rules = new GameRules();
    ServerPlayer p = player("Attacker", new JsonObject());
    p.setPos(0.5, in.get("y").getAsDouble(), 0.5);
    p.currentImpulseImpactPos = in.get("impact").isJsonNull() ? null : new Vec3(0, in.get("impact").getAsDouble(), 0);
    p.setIgnoreFallDamageFromCurrentImpulse(in.get("ignore").getAsBoolean());
    effect_trace_oracle.put(Player.class, "currentImpulseContextResetGraceTime", p, in.get("grace").getAsInt());
    boolean hurt = p.causeFallDamage(in.get("distance").getAsFloat(), 1.0F, effect_trace_oracle.source("minecraft:fall", null));
    return effect_trace_oracle.array(hurt, bits(1000.0F - p.getHealth()), impulse(p));
  }

  public static void main(String[] a) throws Throwable {
    loot_oracle.boot();
    effect_trace_oracle.makeStubs();
    effect_trace_oracle.put(PlayerList.class, "players", effect_trace_oracle.playerList, new ArrayList<>());
    effect_trace_oracle.put(ServerLevel.class, "players", effect_trace_oracle.level, new ArrayList<>());
    switch (a[0]) {
      case "effects" -> effect_trace_oracle.each(a[1], a[2], melee_enchantment_oracle::effects);
      case "protection" -> effect_trace_oracle.each(a[1], a[2], melee_enchantment_oracle::protection);
      case "weapon" -> effect_trace_oracle.each(a[1], a[2], melee_enchantment_oracle::weapon);
      case "attack" -> effect_trace_oracle.each(a[1], a[2], melee_enchantment_oracle::attack);
      case "fall" -> effect_trace_oracle.each(a[1], a[2], melee_enchantment_oracle::fall);
      default -> throw new IllegalArgumentException(a[0]);
    }
  }
}
