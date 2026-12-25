// SPDX-License-Identifier: GPL-2.0-only
import com.google.gson.*;
import com.mojang.serialization.DataResult;
import io.netty.buffer.*;
import java.nio.file.*;
import java.util.*;
import java.util.function.Consumer;
import net.minecraft.SharedConstants;
import net.minecraft.core.*;
import net.minecraft.core.component.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.*;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.item.*;

/**
 * Vectors for the persistent and stream codecs of the item components attribute_modifiers (12),
 * food (20), potion_contents (31) and suspicious_stew_effects (32), and of item stacks that carry
 * them, from the unchanged original classes. Run by tools/item_effect_components_generate.py.
 *
 *   OUT    fixture path
 */
public class item_effect_components_oracle {
  static final int MODIFIERS = 12, FOOD = 20, POTION = 31, STEW = 32;
  static RegistryAccess access;
  static JsonArray nbtCases = new JsonArray(), wireCases = new JsonArray(), stackCases = new JsonArray();

  static String base64(byte[] bytes) { return Base64.getEncoder().encodeToString(bytes); }

  static String nbt(Tag tag) throws Exception {
    ByteBuf raw = Unpooled.buffer();
    NbtIo.writeAnyTag(tag, new ByteBufOutputStream(raw));
    return base64(ByteBufUtil.getBytes(raw));
  }

  @SuppressWarnings("unchecked")
  static DataComponentType<Object> type(int id) {
    return (DataComponentType<Object>) BuiltInRegistries.DATA_COMPONENT_TYPE.byId(id);
  }

  static byte[] wire(int id, Object value) {
    RegistryFriendlyByteBuf out = new RegistryFriendlyByteBuf(Unpooled.buffer(), access);
    type(id).streamCodec().encode(out, value);
    return ByteBufUtil.getBytes(out);
  }

  static DataResult<Tag> persistent(int id, Object value) {
    return type(id).codecOrThrow().encodeStart(access.createSerializationContext(NbtOps.INSTANCE), value);
  }

  /** SNBT cannot spell the empty key of a wrapped list element, so the cases call it "wrapped". */
  static Tag unwrapNames(Tag tag) {
    if (tag instanceof ListTag list) list.forEach(item_effect_components_oracle::unwrapNames);
    if (tag instanceof CompoundTag map) {
      for (String key : List.copyOf(map.getAllKeys())) {
        Tag value = unwrapNames(map.get(key));
        if (key.equals("wrapped")) { map.remove(key); map.put("", value); }
      }
    }
    return tag;
  }

  /** One persistent form: accepted or not, and what the original writes back. */
  static void read(int id, String snbt) throws Exception {
    Tag input = unwrapNames(new TagParser(new com.mojang.brigadier.StringReader(snbt)).readValue());
    JsonObject out = new JsonObject();
    out.addProperty("component", id);
    out.addProperty("snbt", snbt);
    out.addProperty("nbt", nbt(input));
    DataResult<Object> result = type(id).codecOrThrow().parse(access.createSerializationContext(NbtOps.INSTANCE), input);
    out.addProperty("accepted", result.isSuccess());
    if (result.isSuccess()) {
      Object value = result.getOrThrow();
      out.addProperty("wire", base64(wire(id, value)));
      out.addProperty("encoded", nbt(persistent(id, value).getOrThrow()));
    }
    nbtCases.add(out);
  }

  /** One stream form; "encoded" is null when the persistent encoder refuses the value. */
  static void stream(int id, String name, Consumer<RegistryFriendlyByteBuf> writer) throws Exception {
    RegistryFriendlyByteBuf in = new RegistryFriendlyByteBuf(Unpooled.buffer(), access);
    writer.accept(in);
    JsonObject out = new JsonObject();
    out.addProperty("component", id);
    out.addProperty("name", name);
    out.addProperty("wire", base64(ByteBufUtil.getBytes(in)));
    try {
      Object value = type(id).streamCodec().decode(in);
      if (in.isReadable()) throw new IllegalStateException("trailing bytes in " + name);
      out.addProperty("accepted", true);
      out.addProperty("canonical", base64(wire(id, value)));
      DataResult<Tag> encoded = persistent(id, value);
      if (encoded.isSuccess()) out.addProperty("encoded", nbt(encoded.getOrThrow()));
      else out.add("encoded", JsonNull.INSTANCE);
    } catch (IllegalStateException error) {
      throw error;
    } catch (RuntimeException error) {
      out.addProperty("accepted", false);
    }
    wireCases.add(out);
  }

  static void stack(String snbt) throws Exception {
    Tag input = TagParser.parseTag(snbt);
    JsonObject out = new JsonObject();
    out.addProperty("snbt", snbt);
    out.addProperty("nbt", nbt(input));
    var ops = access.createSerializationContext(NbtOps.INSTANCE);
    DataResult<ItemStack> result = ItemStack.CODEC.parse(ops, input);
    out.addProperty("accepted", result.isSuccess());
    if (result.isSuccess()) {
      ItemStack stack = result.getOrThrow();
      out.addProperty("encoded", nbt(ItemStack.CODEC.encodeStart(ops, stack).getOrThrow()));
      RegistryFriendlyByteBuf wire = new RegistryFriendlyByteBuf(Unpooled.buffer(), access);
      ItemStack.STREAM_CODEC.encode(wire, stack);
      out.addProperty("wire", base64(ByteBufUtil.getBytes(wire)));
    }
    stackCases.add(out);
  }

  static void reads() throws Exception {
    String armor = "type:\"minecraft:generic.armor\",id:\"minecraft:a\",amount:1.5d,operation:\"add_value\"";
    for (String value : List.of(
        "{modifiers:[]}", "[]", "[B;]", "[I;]", "[L;]", "{modifiers:[I;]}", "{}", "\"minecraft:a\"", "[I;1]", "1",
        "{modifiers:[],show_in_tooltip:0b}", "{modifiers:[],show_in_tooltip:1b}", "{modifiers:[],show_in_tooltip:256}",
        "{modifiers:[],show_in_tooltip:2.9d}", "{modifiers:[],show_in_tooltip:\"no\"}", "{modifiers:[],extra:1}",
        "{modifiers:{}}", "{modifiers:[{" + armor + "}]}", "[{" + armor + "}]", "[{wrapped:{" + armor + "}}]",
        "{modifiers:[{wrapped:{" + armor + "}}],show_in_tooltip:0b}",
        "[{" + armor + ",slot:\"any\"}]", "[{" + armor + ",slot:\"mainhand\"},{" + armor + ",slot:\"offhand\"}]",
        "[{" + armor + ",slot:\"hand\"},{" + armor + ",slot:\"feet\"},{" + armor + ",slot:\"legs\"},{" + armor + ",slot:\"chest\"}]",
        "[{" + armor + ",slot:\"head\"},{" + armor + ",slot:\"armor\"},{" + armor + ",slot:\"body\"}]",
        "[{" + armor + ",slot:\"saddle\"}]", "[{" + armor + ",slot:1}]", "[{" + armor + ",slot:\"MAINHAND\"}]",
        "[{" + armor + ",display:{type:\"hidden\"}}]",
        "[{type:\"player.sneaking_speed\",id:\"x\",amount:1,operation:\"add_multiplied_base\"}]",
        "[{type:\":generic.scale\",id:\":x/y\",amount:1.1f,operation:\"add_multiplied_total\"}]",
        "[{type:\"generic.scale\",id:\"\",amount:9007199254740993l,operation:\"add_value\"}]",
        "[{type:\"generic.scale\",id:\"minecraft:\",amount:-3b,operation:\"add_value\"}]",
        "[{type:\"generic.scale\",id:\"a:b:c\",amount:1,operation:\"add_value\"}]",
        "[{type:\"generic.scale\",id:\"A\",amount:1,operation:\"add_value\"}]",
        "[{type:\"generic.scale\",id:\"a b\",amount:1,operation:\"add_value\"}]",
        "[{type:\"generic.scale\",id:\"x\",amount:1,operation:\"add\"}]",
        "[{type:\"generic.scale\",id:\"x\",amount:1,operation:0}]",
        "[{type:\"generic.scale\",id:\"x\",amount:\"1\",operation:\"add_value\"}]",
        "[{type:\"generic.scale\",id:\"x\",amount:1}]", "[{type:\"generic.scale\",amount:1,operation:\"add_value\"}]",
        "[{type:\"generic.scale\",id:\"x\",operation:\"add_value\"}]", "[{id:\"x\",amount:1,operation:\"add_value\"}]",
        "[{type:\"scale\",id:\"x\",amount:1,operation:\"add_value\"}]")) read(MODIFIERS, value);
    // Every attribute by name.
    for (var id : BuiltInRegistries.ATTRIBUTE.keySet().stream().sorted(Comparator.comparingInt(k ->
        BuiltInRegistries.ATTRIBUTE.getId(BuiltInRegistries.ATTRIBUTE.get(k)))).toList())
      read(MODIFIERS, "[{type:\"" + id + "\",id:\"x\",amount:1,operation:\"add_value\"}]");

    for (String value : List.of(
        "{nutrition:4,saturation:2.4f}", "{nutrition:4}", "{saturation:2.4f}", "[]", "\"minecraft:apple\"", "{}",
        "{nutrition:0,saturation:-1}", "{nutrition:-1,saturation:1}", "{nutrition:3.9d,saturation:2.1d}",
        "{nutrition:4294967298l,saturation:16777217}", "{nutrition:1,saturation:16777217l}",
        "{nutrition:1,saturation:\"1\"}", "{nutrition:1,saturation:1,can_always_eat:1b}",
        "{nutrition:1,saturation:1,can_always_eat:0b}", "{nutrition:1,saturation:1,can_always_eat:\"x\"}",
        "{nutrition:1,saturation:1,eat_seconds:1.6f}", "{nutrition:1,saturation:1,eat_seconds:1.6d}",
        "{nutrition:1,saturation:1,eat_seconds:0.8f}", "{nutrition:1,saturation:1,eat_seconds:0}",
        "{nutrition:1,saturation:1,eat_seconds:-1}", "{nutrition:1,saturation:1,eat_seconds:1e39d}",
        "{nutrition:1,saturation:1,eat_seconds:1.0E-45f}", "{nutrition:1,saturation:1,effects:[]}",
        "{nutrition:1,saturation:1,effects:[L;]}", "{nutrition:1,saturation:1,effects:{}}",
        "{nutrition:1,saturation:1,effects:[{}]}", "{nutrition:1,saturation:1,effects:[{effect:{}}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\"}}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\"},probability:1.0f}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\"},probability:0.0f}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\"},probability:-0.0f}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\"},probability:0.30000001f},{wrapped:{effect:{id:\"speed\"}}}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\"},probability:1.1f}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\"},probability:\"1\"}]}",
        "{nutrition:1,saturation:1,effects:[{effect:{id:\"speed\",hidden_effect:{duration:5}}}]}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"bowl\"}}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:bowl\",count:7}}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:bowl\",count:\"x\"}}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:bowl\",count:300}}",
        "{nutrition:1,saturation:1,using_converts_to:{}}", "{nutrition:1,saturation:1,using_converts_to:\"minecraft:bowl\"}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:air\"}}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:potion\",components:{potion_contents:\"water\"}}}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:potion\",components:{potion_contents:{}}}}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:potion\",components:{\"!potion_contents\":{}}}}",
        "{nutrition:1,saturation:1,using_converts_to:{id:\"minecraft:potion\",components:{potion_contents:\"nothing\"}}}"
        )) read(FOOD, value);

    for (String value : List.of(
        "{}", "\"minecraft:water\"", "\"water\"", "\":water\"", "\"minecraft:nothing\"", "\"\"", "[]", "1",
        "{potion:\"swiftness\"}", "{potion:\"minecraft:nothing\"}", "{potion:1}", "{Potion:\"minecraft:water\"}",
        "{custom_color:16711680}", "{custom_color:-1}", "{custom_color:4294967295l}", "{custom_color:1.9f}",
        "{custom_color:\"red\"}", "{custom_effects:[]}", "{custom_effects:[I;]}", "{custom_effects:[I;1]}",
        "{custom_effects:{}}", "{custom_effects:[{}]}", "{custom_effects:[\"speed\"]}",
        "{custom_effects:[{id:\"speed\"}]}", "{custom_effects:[{wrapped:{id:\"speed\"}}]}",
        "{custom_effects:[{id:\"minecraft:nothing\"}]}", "{custom_effects:[{id:1b}]}",
        "{custom_effects:[{id:\"speed\",amplifier:0b,duration:0,ambient:0b,show_particles:1b}]}",
        "{custom_effects:[{id:\"speed\",amplifier:-1b}]}", "{custom_effects:[{id:\"speed\",amplifier:255}]}",
        "{custom_effects:[{id:\"speed\",amplifier:256}]}", "{custom_effects:[{id:\"speed\",amplifier:4.7d}]}",
        "{custom_effects:[{id:\"speed\",amplifier:\"1\"}]}", "{custom_effects:[{id:\"speed\",duration:-1}]}",
        "{custom_effects:[{id:\"speed\",duration:\"1\"}]}", "{custom_effects:[{id:\"speed\",ambient:1b,duration:3s}]}",
        "{custom_effects:[{id:\"speed\",ambient:\"1\"}]}", "{custom_effects:[{id:\"speed\",show_particles:0b}]}",
        "{custom_effects:[{id:\"speed\",show_particles:0b,show_icon:1b}]}", "{custom_effects:[{id:\"speed\",show_icon:0b}]}",
        "{custom_effects:[{id:\"speed\",show_icon:\"1\"}]}",
        "{custom_effects:[{id:\"speed\",amplifier:2b,duration:20,hidden_effect:{amplifier:1b,duration:40}}]}",
        "{custom_effects:[{id:\"speed\",hidden_effect:{hidden_effect:{duration:9}}}]}",
        "{custom_effects:[{id:\"speed\",hidden_effect:{id:\"minecraft:nothing\"}}]}",
        "{custom_effects:[{id:\"speed\",hidden_effect:[]}]}", "{custom_effects:[{id:\"speed\",hidden_effect:{duration:\"x\"}}]}",
        "{potion:\"minecraft:long_swiftness\",custom_color:1,custom_effects:[{id:\"minecraft:wither\",duration:200,amplifier:1b,show_particles:0b},{id:\"luck\"}],extra:1}"
        )) read(POTION, value);
    for (var id : BuiltInRegistries.POTION) read(POTION, "\"" + BuiltInRegistries.POTION.getKey(id) + "\"");

    for (String value : List.of(
        "[]", "[B;]", "[I;1]", "{}", "{effects:[]}", "\"speed\"", "[{id:\"speed\"}]", "[{id:\"speed\",duration:160}]",
        "[{id:\"speed\",duration:161}]", "[{id:\"speed\",duration:\"x\"}]", "[{id:\"speed\",duration:{}}]",
        "[{id:\"speed\",duration:-1}]", "[{id:\"speed\",duration:7.9d}]", "[{wrapped:{id:\"speed\",duration:7}}]", "[{duration:7}]",
        "[{id:\"nothing\"}]", "[{id:\"speed\"},{id:\"speed\",duration:3}]")) read(STEW, value);
    for (var effect : BuiltInRegistries.MOB_EFFECT)
      read(STEW, "[{id:\"" + BuiltInRegistries.MOB_EFFECT.getKey(effect) + "\",duration:1}]");
  }

  static void entry(RegistryFriendlyByteBuf b, int type, String id, double amount, int operation, int slot) {
    b.writeVarInt(type); b.writeUtf(id); b.writeDouble(amount); b.writeVarInt(operation); b.writeVarInt(slot);
  }

  static void details(RegistryFriendlyByteBuf b, int amplifier, int duration, int flags, boolean hidden) {
    b.writeVarInt(amplifier); b.writeVarInt(duration);
    b.writeBoolean((flags & 1) != 0); b.writeBoolean((flags & 2) != 0); b.writeBoolean((flags & 4) != 0);
    b.writeBoolean(hidden);
  }

  static void food(RegistryFriendlyByteBuf b, int nutrition, float saturation, float seconds) {
    b.writeVarInt(nutrition); b.writeFloat(saturation); b.writeBoolean(false); b.writeFloat(seconds);
  }

  static void streams() throws Exception {
    int attributes = BuiltInRegistries.ATTRIBUTE.size(), effects = BuiltInRegistries.MOB_EFFECT.size(), potions = BuiltInRegistries.POTION.size();
    for (int slot = -1; slot <= 10; slot++) {
      int value = slot;
      stream(MODIFIERS, "slot " + slot, b -> { b.writeVarInt(1); entry(b, 0, "minecraft:a", 1, 0, value); b.writeBoolean(true); });
    }
    for (int operation = -1; operation <= 3; operation++) {
      int value = operation;
      stream(MODIFIERS, "operation " + operation, b -> { b.writeVarInt(1); entry(b, 0, "minecraft:a", -0.0, value, 0); b.writeBoolean(false); });
    }
    for (int id : new int[] {-1, 0, attributes - 1, attributes})
      stream(MODIFIERS, "attribute " + id, b -> { b.writeVarInt(1); entry(b, id, "minecraft:a", Double.NaN, 1, 1); b.writeBoolean(true); });
    for (String name : List.of("a", ":a", "", "minecraft:", "a:b:c", "A", "a b", "other:x/y"))
      stream(MODIFIERS, "id '" + name + "'", b -> { b.writeVarInt(1); entry(b, 1, name, 1, 1, 1); b.writeBoolean(true); });
    stream(MODIFIERS, "two entries out of range", b -> { b.writeVarInt(2); entry(b, 1, "a", 1, 7, 70000); entry(b, 2, "other:b", 2, 2, 9); b.writeBoolean(true); });
    stream(MODIFIERS, "negative count", b -> { b.writeVarInt(-1); b.writeBoolean(true); });

    for (int nutrition : new int[] {-1, 0, Integer.MAX_VALUE})
      stream(FOOD, "nutrition " + nutrition, b -> { food(b, nutrition, 1, 1.6f); b.writeBoolean(false); b.writeVarInt(0); });
    for (float seconds : new float[] {0f, -0f, -1f, Float.NaN, Float.POSITIVE_INFINITY, Float.MAX_VALUE, Float.MIN_VALUE, 1.5f})
      stream(FOOD, "seconds " + seconds, b -> { food(b, 1, Float.NaN, seconds); b.writeBoolean(false); b.writeVarInt(0); });
    for (float probability : new float[] {0f, -0f, 0.5f, 1f, 1.0000001f, Float.NaN})
      stream(FOOD, "probability " + probability, b -> { food(b, 1, 1, 1); b.writeBoolean(false); b.writeVarInt(1); b.writeVarInt(0); details(b, 300, -1, 7, false); b.writeFloat(probability); });
    stream(FOOD, "hidden effect", b -> { food(b, 1, 1, 1); b.writeBoolean(false); b.writeVarInt(1); b.writeVarInt(1); details(b, 1, 2, 0, true); details(b, 3, 4, 7, false); b.writeFloat(1); });
    stream(FOOD, "effect out of range", b -> { food(b, 1, 1, 1); b.writeBoolean(false); b.writeVarInt(1); b.writeVarInt(effects); details(b, 0, 0, 0, false); b.writeFloat(1); });
    stream(FOOD, "remainder with count", b -> { food(b, 1, 1, 1); b.writeBoolean(true); b.writeVarInt(5); b.writeVarInt(BuiltInRegistries.ITEM.getId(Items.BOWL)); b.writeVarInt(0); b.writeVarInt(0); b.writeVarInt(0); });
    stream(FOOD, "remainder count 200", b -> { food(b, 1, 1, 1); b.writeBoolean(true); b.writeVarInt(200); b.writeVarInt(BuiltInRegistries.ITEM.getId(Items.BOWL)); b.writeVarInt(0); b.writeVarInt(0); b.writeVarInt(0); });
    stream(FOOD, "remainder empty", b -> { food(b, 1, 1, 1); b.writeBoolean(true); b.writeVarInt(0); b.writeVarInt(0); });

    for (int id : new int[] {-1, 0, potions - 1, potions})
      stream(POTION, "potion " + id, b -> { b.writeBoolean(true); b.writeVarInt(id); b.writeBoolean(true); b.writeInt(-5); b.writeVarInt(0); });
    for (int id : new int[] {-1, 0, effects - 1, effects})
      stream(POTION, "effect " + id, b -> { b.writeBoolean(false); b.writeBoolean(false); b.writeVarInt(1); b.writeVarInt(id); details(b, 0, 1, 6, false); });
    for (int amplifier : new int[] {Integer.MIN_VALUE, -1, 0, 127, 128, 255, 256})
      stream(POTION, "amplifier " + amplifier, b -> { b.writeBoolean(false); b.writeBoolean(false); b.writeVarInt(1); b.writeVarInt(3); details(b, amplifier, Integer.MIN_VALUE, 5, false); });
    for (int flags = 0; flags < 8; flags++) {
      int value = flags;
      stream(POTION, "flags " + flags, b -> { b.writeBoolean(false); b.writeBoolean(false); b.writeVarInt(1); b.writeVarInt(3); details(b, 0, 0, value, false); });
    }
    stream(POTION, "hidden chain", b -> { b.writeBoolean(false); b.writeBoolean(false); b.writeVarInt(1); b.writeVarInt(3); details(b, 3, 1, 6, true); details(b, 2, 2, 6, true); details(b, 900, 3, 6, false); });

    for (int id : new int[] {-1, 0, effects - 1, effects})
      stream(STEW, "effect " + id, b -> { b.writeVarInt(1); b.writeVarInt(id); b.writeVarInt(160); });
    stream(STEW, "durations", b -> { b.writeVarInt(3); b.writeVarInt(1); b.writeVarInt(-1); b.writeVarInt(1); b.writeVarInt(0); b.writeVarInt(2); b.writeVarInt(161); });
  }

  static void stacks() throws Exception {
    for (String value : List.of(
        "{id:\"potion\",components:{potion_contents:\"water\"}}",
        "{id:\"potion\",count:3,components:{potion_contents:{}}}",
        "{id:\"potion\",components:{\"!potion_contents\":{}}}",
        "{id:\"stone\",components:{potion_contents:{}}}",
        "{id:\"stone\",components:{\"!potion_contents\":{}}}",
        "{id:\"tipped_arrow\",count:64,components:{potion_contents:{potion:\"poison\",custom_effects:[{id:\"speed\",hidden_effect:{duration:3}}]}}}",
        "{id:\"suspicious_stew\",components:{suspicious_stew_effects:[{id:\"minecraft:saturation\",duration:7}]}}",
        "{id:\"suspicious_stew\",components:{suspicious_stew_effects:[]}}",
        "{id:\"apple\",components:{food:{nutrition:4,saturation:2.4f}}}",
        "{id:\"apple\",components:{food:{nutrition:4,saturation:2.5f}}}",
        "{id:\"mushroom_stew\",components:{food:{nutrition:6,saturation:7.2f,using_converts_to:{id:\"bowl\"}}}}",
        "{id:\"diamond_sword\",components:{attribute_modifiers:[]}}",
        "{id:\"stone\",components:{attribute_modifiers:[]}}",
        "{id:\"stone\",components:{attribute_modifiers:{modifiers:[],show_in_tooltip:0b}}}",
        "{id:\"stick\",components:{attribute_modifiers:[{type:\"generic.scale\",id:\"x\",amount:1,operation:\"add_value\",slot:\"mainhand\"}]}}",
        "{id:\"potion\",components:{potion_contents:{potion:\"nothing\"}}}")) stack(value);
  }

  static JsonArray defaults() throws Exception {
    Map<String, JsonObject> found = new LinkedHashMap<>();
    for (Item item : BuiltInRegistries.ITEM) {
      for (int id : new int[] {MODIFIERS, FOOD, POTION, STEW}) {
        Object value = item.components().get(type(id));
        if (value == null) continue;
        String wire = base64(wire(id, value));
        if (found.containsKey(id + " " + wire)) continue;
        JsonObject out = new JsonObject();
        out.addProperty("component", id);
        out.addProperty("item", BuiltInRegistries.ITEM.getKey(item).toString());
        out.addProperty("wire", wire);
        out.addProperty("encoded", nbt(persistent(id, value).getOrThrow()));
        found.put(id + " " + wire, out);
      }
    }
    JsonArray out = new JsonArray();
    found.values().forEach(out::add);
    return out;
  }

  static void section(StringBuilder out, String name, JsonArray rows, boolean last) {
    Gson gson = new GsonBuilder().serializeNulls().disableHtmlEscaping().create();
    out.append("\"").append(name).append("\":[\n");
    for (int i = 0; i < rows.size(); i++) out.append(gson.toJson(rows.get(i))).append(i + 1 < rows.size() ? ",\n" : "\n");
    out.append(last ? "]\n" : "],\n");
  }

  public static void main(String[] args) throws Exception {
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    access = RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
    JsonArray defaults = defaults(), names = new JsonArray();
    BuiltInRegistries.ATTRIBUTE.forEach(a -> names.add(BuiltInRegistries.ATTRIBUTE.getKey(a).toString()));
    reads();
    streams();
    stacks();
    StringBuilder out = new StringBuilder("{\"minecraft\":\"1.21\",\"oracle\":\"tools/item_effect_components_oracle.java\",\n");
    out.append("\"attributes\":").append(names).append(",\n");
    section(out, "defaults", defaults, false);
    section(out, "persistent", nbtCases, false);
    section(out, "stream", wireCases, false);
    section(out, "stacks", stackCases, true);
    Files.writeString(Path.of(args[0]), out.append("}\n"));
  }
}
