import com.google.gson.*;
import java.lang.reflect.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import net.minecraft.commands.*;
import net.minecraft.core.*;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.*;
import net.minecraft.locale.Language;
import net.minecraft.network.chat.Component;
import net.minecraft.resources.*;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.player.*;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.inventory.AnvilMenu;
import net.minecraft.world.inventory.ContainerLevelAccess;
import net.minecraft.world.item.*;
import net.minecraft.world.item.alchemy.*;
import net.minecraft.world.item.enchantment.*;

/**
 * Local differential oracle for the anvil and /enchant (issue #49).
 *
 * Runs the UNCHANGED original AnvilMenu, Item and EnchantCommand classes and reuses the boot code
 * and registries of loot_oracle. Synthetic parts: a player allocated without its constructor and
 * the null ContainerLevelAccess of the menu.
 *
 *   names OUT          default en_us name of every item and of the variants its stack selects
 *   anvil IN OUT       AnvilMenu.createResult: result, level cost and used repair materials
 *   enchant IN OUT     EnchantCommand.enchant on one held stack: stack or failure
 *   tree               permission-2 command packet of a tree that holds only /enchant
 *   order              which of two exclusive enchantments of one book wins in this JVM
 */
public class anvil_result_oracle {
  static final Gson GSON = new GsonBuilder().serializeNulls().disableHtmlEscaping().create();
  static final String[] TEXTS = {
    "block.minecraft.ominous_banner", "filled_map.buried_treasure", "filled_map.explorer_jungle", "filled_map.explorer_swamp",
    "filled_map.mansion", "filled_map.monument", "filled_map.trial_chambers", "filled_map.village_desert",
    "filled_map.village_plains", "filled_map.village_savanna", "filled_map.village_snowy", "filled_map.village_taiga",
  };

  static void put(Class<?> owner, String field, Object target, Object value) throws Throwable {
    Field f = owner.getDeclaredField(field);
    loot_oracle.unsafe.putObject(target, loot_oracle.unsafe.objectFieldOffset(f), value);
  }

  static ServerPlayer player(boolean creative) throws Throwable {
    ServerPlayer p = (ServerPlayer) loot_oracle.unsafe.allocateInstance(ServerPlayer.class);
    Abilities abilities = new Abilities();
    abilities.instabuild = creative;
    put(Player.class, "abilities", p, abilities);
    put(Player.class, "inventory", p, new Inventory(p));
    put(Player.class, "gameProfile", p, new com.mojang.authlib.GameProfile(new UUID(1, 2), "Holder"));
    return p;
  }

  static String path(ResourceLocation id) { return id.getPath(); }
  static String text(ItemStack s) { return s.getHoverName().getString(); }

  static JsonObject names() {
    JsonObject items = new JsonObject(), variants = new JsonObject(), repair = new JsonObject(), texts = new JsonObject();
    for (Item item : BuiltInRegistries.ITEM) {
      String id = path(BuiltInRegistries.ITEM.getKey(item));
      items.addProperty(id, text(new ItemStack(item)));
      JsonArray materials = new JsonArray();
      for (Item other : BuiltInRegistries.ITEM) {
        if (item.isValidRepairItem(new ItemStack(item), new ItemStack(other))) materials.add(path(BuiltInRegistries.ITEM.getKey(other)));
      }
      if (!materials.isEmpty()) repair.add(id, materials);
    }
    items.addProperty("air", Language.getInstance().getOrDefault("block.minecraft.air"));
    for (Item item : new Item[] {Items.POTION, Items.SPLASH_POTION, Items.LINGERING_POTION, Items.TIPPED_ARROW}) {
      JsonObject rows = new JsonObject();
      for (Potion potion : BuiltInRegistries.POTION) {
        rows.addProperty(path(BuiltInRegistries.POTION.getKey(potion)), text(PotionContents.createItemStack(item, BuiltInRegistries.POTION.wrapAsHolder(potion))));
      }
      variants.add(path(BuiltInRegistries.ITEM.getKey(item)), rows);
    }
    JsonObject shields = new JsonObject();
    for (DyeColor color : DyeColor.values()) {
      ItemStack shield = new ItemStack(Items.SHIELD);
      shield.set(DataComponents.BASE_COLOR, color);
      shields.addProperty(color.getName(), text(shield));
    }
    variants.add("shield", shields);
    ItemStack compass = new ItemStack(Items.COMPASS);
    compass.set(DataComponents.LODESTONE_TRACKER, new net.minecraft.world.item.component.LodestoneTracker(Optional.empty(), true));
    JsonObject lodestone = new JsonObject();
    lodestone.addProperty("lodestone", text(compass));
    variants.add("compass", lodestone);
    JsonObject head = new JsonObject();
    head.addProperty("named", Language.getInstance().getOrDefault("block.minecraft.player_head.named"));
    variants.add("player_head", head);
    for (String key : TEXTS) {
      if (!Language.getInstance().has(key)) throw new IllegalStateException("no text for " + key);
      texts.addProperty(key, Language.getInstance().getOrDefault(key));
    }
    JsonObject out = new JsonObject();
    out.add("items", items);
    out.add("variants", variants);
    out.add("texts", texts);
    out.add("repair", repair);
    return out;
  }

  static ItemStack stack(JsonElement e) { return e == null || e.isJsonNull() ? ItemStack.EMPTY : loot_oracle.stack(e.getAsJsonObject()); }

  static JsonObject anvil(JsonObject in) throws Throwable {
    ServerPlayer p = player(in.has("creative") && in.get("creative").getAsBoolean());
    AnvilMenu menu = new AnvilMenu(1, p.getInventory(), ContainerLevelAccess.NULL);
    ItemStack base = stack(in.get("base")), addition = stack(in.get("addition"));
    JsonObject out = new JsonObject();
    out.addProperty("base", loot_oracle.wire(base));
    out.addProperty("addition", loot_oracle.wire(addition));
    out.add("name", in.has("name") ? in.get("name") : JsonNull.INSTANCE);
    out.addProperty("creative", p.getAbilities().instabuild);
    menu.getSlot(0).set(base);
    menu.getSlot(1).set(addition);
    if (in.has("name")) menu.setItemName(in.get("name").getAsString());
    out.addProperty("result", loot_oracle.wire(menu.getSlot(2).getItem()));
    out.addProperty("cost", menu.getCost());
    Field count = AnvilMenu.class.getDeclaredField("repairItemCountCost");
    count.setAccessible(true);
    out.addProperty("materials", count.getInt(menu));
    return out;
  }

  static Holder<Enchantment> enchantment(String id) {
    return loot_oracle.access.registryOrThrow(Registries.ENCHANTMENT).getHolderOrThrow(ResourceKey.create(Registries.ENCHANTMENT, ResourceLocation.parse(id)));
  }

  static JsonObject enchant(JsonObject in) throws Throwable {
    ServerPlayer p = player(false);
    ItemStack held = stack(in.get("stack"));
    Holder<Enchantment> holder = enchantment(in.get("enchantment").getAsString());
    int level = in.get("level").getAsInt();
    JsonObject out = new JsonObject();
    out.addProperty("stack", loot_oracle.wire(held));
    out.add("enchantment", in.get("enchantment"));
    out.addProperty("level", level);
    p.getInventory().setItem(0, held);
    CommandSourceStack source = (CommandSourceStack) loot_oracle.unsafe.allocateInstance(CommandSourceStack.class);
    put(CommandSourceStack.class, "source", source, CommandSource.NULL);
    Method enchant = net.minecraft.server.commands.EnchantCommand.class.getDeclaredMethod("enchant", CommandSourceStack.class, Collection.class, Holder.class, int.class);
    enchant.setAccessible(true);
    try {
      out.addProperty("changed", (Integer) enchant.invoke(null, source, List.of(p), holder, level));
      out.addProperty("result", loot_oracle.wire(p.getInventory().getItem(0)));
      out.add("full_name", JsonParser.parseString(loot_oracle.gson(Enchantment.getFullname(holder, level))));
    } catch (InvocationTargetException e) {
      if (!(e.getCause() instanceof com.mojang.brigadier.exceptions.CommandSyntaxException c)) throw e;
      out.add("error", JsonParser.parseString(loot_oracle.gson((Component) c.getRawMessage())));
    }
    return out;
  }

  public static void main(String[] a) throws Throwable {
    loot_oracle.boot();
    switch (a[0]) {
      case "names" -> Files.writeString(Path.of(a[1]), GSON.toJson(names()));
      case "anvil", "enchant" -> {
        JsonArray rows = new JsonArray();
        for (JsonElement e : JsonParser.parseString(Files.readString(Path.of(a[1]))).getAsJsonArray()) {
          rows.add(a[0].equals("anvil") ? anvil(e.getAsJsonObject()) : enchant(e.getAsJsonObject()));
        }
        Files.writeString(Path.of(a[2]), GSON.toJson(rows));
      }
      case "tree" -> {
        com.mojang.brigadier.CommandDispatcher<CommandSourceStack> dispatcher = new com.mojang.brigadier.CommandDispatcher<>();
        net.minecraft.server.commands.EnchantCommand.register(dispatcher, CommandBuildContext.simple(loot_oracle.access, net.minecraft.world.flag.FeatureFlags.VANILLA_SET));
        @SuppressWarnings({"unchecked", "rawtypes"})
        var packet = new net.minecraft.network.protocol.game.ClientboundCommandsPacket((com.mojang.brigadier.tree.RootCommandNode) dispatcher.getRoot());
        var buffer = new net.minecraft.network.FriendlyByteBuf(io.netty.buffer.Unpooled.buffer());
        net.minecraft.network.protocol.game.ClientboundCommandsPacket.STREAM_CODEC.encode(buffer, packet);
        byte[] bytes = new byte[buffer.readableBytes()];
        buffer.readBytes(bytes);
        System.err.println("tree " + loot_oracle.hex(bytes));
      }
      case "order" -> {
        JsonObject in = JsonParser.parseString("""
          {"base": {"id": "minecraft:iron_sword", "count": 1}, "addition": {"id": "minecraft:enchanted_book", "count": 1,
           "components": {"minecraft:stored_enchantments": {"levels": {"minecraft:sharpness": 1, "minecraft:smite": 1}}}}}""").getAsJsonObject();
        System.err.println("result " + anvil(in).get("result").getAsString());
      }
      default -> throw new IllegalArgumentException(a[0]);
    }
    System.exit(0);
  }
}
