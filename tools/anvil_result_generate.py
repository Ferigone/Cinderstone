#!/usr/bin/env python3
"""Generate item names, repair materials and anvil//enchant vectors from the unchanged original classes.

    python3 tools/anvil_result_generate.py --oracle-dir /path/to/oracle

writes

* `fixtures/item-names-1.21.json`: item id to default English name (the en_us language data of the
  server), the names a stack's potion, colour or lodestone selects, the texts of named maps and
  banners, and the items that repair each item;
* `fixtures/anvil-result-vectors.json`: AnvilMenu.createResult and EnchantCommand.enchant.

The oracle directory is built by tools/loot_oracle_setup.py; nothing in it may be committed. The
results come from tools/anvil_result_oracle.java, which this script compiles into a temporary
directory. Java walks the enchantments of the second input in the order of their identity hashes,
which changes between runs (mode `order` shows it), so no scenario here depends on that order.
"""
import argparse
import json
import os
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ASM = ["--add-exports", "java.base/jdk.internal.org.objectweb.asm=ALL-UNNAMED"]
FACTS = json.loads((ROOT / "fixtures/loot-registry-facts-1.21.json").read_text())
ENCHANTMENTS = {e["id"].removeprefix("minecraft:"): e for e in FACTS["enchantments"]}
MAX_DAMAGE = {"iron_sword": 250, "diamond_pickaxe": 1561, "wooden_axe": 59, "stone_shovel": 131, "bow": 384, "shield": 336,
              "diamond_boots": 429, "mace": 500, "elytra": 432, "trident": 250, "carrot_on_a_stick": 25, "leather_helmet": 55}
MATERIAL = {"iron_sword": "iron_ingot", "diamond_pickaxe": "diamond", "wooden_axe": "cherry_planks", "stone_shovel": "blackstone",
            "shield": "oak_planks", "diamond_boots": "diamond", "mace": "breeze_rod", "elytra": "phantom_membrane", "leather_helmet": "leather"}


def stack(item, count=1, enchantments=None, damage=None, repair_cost=None, **components):
    parts = {"minecraft:" + k: v for k, v in components.items()}
    if enchantments:
        kind = "stored_enchantments" if item == "enchanted_book" else "enchantments"
        parts["minecraft:" + kind] = {"levels": {"minecraft:" + k: v for k, v in enchantments.items()}}
    if damage:
        parts["minecraft:damage"] = damage
    if repair_cost:
        parts["minecraft:repair_cost"] = repair_cost
    return {"id": "minecraft:" + item, "count": count, **({"components": parts} if parts else {})}


def book(**enchantments):
    return stack("enchanted_book", enchantments=enchantments)


def exclusive(a, b):
    return "minecraft:" + b in ENCHANTMENTS[a]["exclusive_set"] or "minecraft:" + a in ENCHANTMENTS[b]["exclusive_set"]


def pick(rng, count):
    """Enchantments that do not exclude each other, so that their order cannot matter."""
    out = {}
    for name in rng.sample(sorted(ENCHANTMENTS), len(ENCHANTMENTS)):
        if len(out) == count:
            break
        if not any(exclusive(name, other) for other in out):
            out[name] = rng.randint(1, ENCHANTMENTS[name]["max_level"])
    return out


def anvil():
    out = []
    # Every enchantment by book on gear that takes it and gear that refuses it.
    for name, fact in ENCHANTMENTS.items():
        for item in ("iron_sword", "diamond_boots"):
            out.append({"base": stack(item), "addition": book(**{name: fact["max_level"]})})
        out.append({"base": stack("trident"), "addition": book(**{name: 1}), "creative": True})
    sword = stack("iron_sword", enchantments={"sharpness": 3, "unbreaking": 2}, damage=120)
    out += [
        # Equal levels rise by one up to the limit, and an over-enchanted base falls to it.
        {"base": sword, "addition": stack("iron_sword", enchantments={"sharpness": 3, "unbreaking": 1}, damage=10)},
        {"base": stack("iron_sword", enchantments={"sharpness": 5}), "addition": book(sharpness=5)},
        {"base": stack("iron_sword", enchantments={"sharpness": 9}), "addition": book(sharpness=1)},
        {"base": stack("iron_sword", enchantments={"sharpness": 255}), "addition": book(sharpness=255)},
        # Exclusive enchantments cost one level each and may refuse the whole result.
        {"base": sword, "addition": book(smite=4)},
        {"base": sword, "addition": book(smite=4, looting=2)},
        {"base": stack("diamond_boots", enchantments={"protection": 4, "depth_strider": 3}), "addition": book(fire_protection=1, frost_walker=1, feather_falling=2)},
        {"base": sword, "addition": book(smite=4), "creative": True},
        # Books combine with books, at half of the item cost.
        {"base": book(sharpness=4), "addition": book(sharpness=4)},
        {"base": book(sharpness=4), "addition": book(mending=1, efficiency=5)},
        {"base": book(sharpness=4), "addition": book(smite=1)},
        {"base": book(silk_touch=1), "addition": book(fortune=3)},
        {"base": book(thorns=3), "addition": stack("iron_sword", enchantments={"sharpness": 1})},
        {"base": stack("book"), "addition": book(sharpness=4)},
        {"base": stack("enchanted_book"), "addition": book(mending=1)},
        {"base": stack("iron_sword"), "addition": stack("enchanted_book")},
        {"base": stack("iron_sword"), "addition": stack("book")},
        # Stacks: every accepted enchantment sets the cost to 40.
        {"base": stack("carved_pumpkin", 3), "addition": book(vanishing_curse=1)},
        {"base": stack("carved_pumpkin", 3), "addition": book(vanishing_curse=1), "creative": True},
        {"base": stack("dirt", 64), "addition": book(sharpness=1), "creative": True},
        {"base": stack("dirt", 64), "addition": book(sharpness=1)},
        # The 40 level cap, and the rename that is exempt from it.
        {"base": stack("iron_sword", repair_cost=31), "addition": book(sharpness=5)},
        {"base": stack("iron_sword", repair_cost=39), "addition": book(sharpness=1)},
        {"base": stack("iron_sword", repair_cost=39), "addition": book(sharpness=1), "creative": True},
        {"base": stack("iron_sword", repair_cost=63), "name": "Named"},
        {"base": stack("iron_sword", repair_cost=63, enchantments={"looting": 3}), "name": "Named"},
        {"base": stack("iron_sword", repair_cost=2147483647), "addition": book(sharpness=1), "creative": True},
        # Names: the default name of the item is no rename.
        {"base": stack("dirt", 64), "name": "Dirt"},
        {"base": stack("dirt", 64), "name": "Earth"},
        {"base": stack("name_tag"), "name": "Dinnerbone"},
        {"base": stack("enchanted_book", enchantments={"mending": 1}), "name": "Repair"},
        {"base": stack("potion", potion_contents={"potion": "minecraft:long_swiftness"}), "name": "Potion of Swiftness"},
        {"base": stack("tipped_arrow", 16, potion_contents={"potion": "minecraft:strong_harming"}), "name": "Arrow of Harming"},
        {"base": stack("shield", base_color="light_blue"), "name": "Light Blue Shield"},
        {"base": stack("shield", base_color="light_blue"), "name": "Shield"},
        {"base": stack("compass", lodestone_tracker={}), "name": "Lodestone Compass"},
        {"base": stack("player_head", profile="Alex"), "name": "Alex's Head"},
        {"base": stack("written_book", written_book_content={"title": "Diary", "author": "Alex", "pages": []}), "name": "Diary"},
        {"base": stack("filled_map", item_name='{"translate":"filled_map.mansion"}'), "name": "Woodland Explorer Map"},
        {"base": stack("dirt", custom_name='{"text":"A","extra":[{"text":"B","bold":true},"C"]}'), "name": "ABC"},
        {"base": stack("dirt", custom_name='"Soil"'), "name": ""},
        {"base": stack("dirt", custom_name='"Soil"')},
        # Materials that come from an item tag.
        {"base": stack("shield", damage=300), "addition": stack("oak_planks", 5)},
        {"base": stack("shield", damage=300), "addition": stack("shield", damage=300)},
        {"base": stack("wooden_axe", damage=50), "addition": stack("warped_planks", 2)},
        {"base": stack("wooden_axe", damage=50), "addition": stack("oak_log", 2)},
        {"base": stack("wooden_axe", damage=50), "addition": stack("wooden_axe", damage=50)},
        {"base": stack("stone_shovel", damage=130), "addition": stack("cobbled_deepslate", 64)},
        {"base": stack("stone_shovel", damage=130), "addition": stack("stone", 64)},
        {"base": stack("stone_shovel"), "addition": stack("cobblestone")},
        {"base": stack("carrot_on_a_stick", damage=20), "addition": stack("carrot_on_a_stick", damage=20)},
        {"base": stack("leather_horse_armor", max_damage=40, max_stack_size=1, damage=20), "addition": stack("leather", 3)},
        {"base": stack("stone_button", max_damage=40, max_stack_size=1, damage=20), "addition": stack("cobblestone", 3)},
        {"base": stack("dirt"), "addition": stack("dirt")},
        {},
    ]
    rng = random.Random(49)
    for _ in range(260):
        item = rng.choice(sorted(MAX_DAMAGE))
        limit = MAX_DAMAGE[item]
        work = lambda: rng.choice((None, None, 1, 3, 7, 15))  # noqa: E731
        base = stack(item, enchantments=pick(rng, rng.randint(0, 4)), damage=rng.choice((None, rng.randrange(limit))), repair_cost=work())
        kind = rng.randrange(4)
        if kind == 0 and item in MATERIAL:
            addition = stack(MATERIAL[item], rng.randint(1, 6), repair_cost=work())
        elif kind <= 2:
            addition = stack("enchanted_book", enchantments=pick(rng, rng.randint(1, 4)), repair_cost=work())
        else:
            addition = stack(item, enchantments=pick(rng, rng.randint(0, 4)), damage=rng.randrange(limit), repair_cost=work())
        row = {"base": base, "addition": addition}
        if rng.random() < 0.2:
            row["name"] = "Worn"
        if rng.random() < 0.3:
            row["creative"] = True
        out.append(row)
    return out


def enchant():
    out = []
    for name, fact in ENCHANTMENTS.items():
        for item in ("iron_sword", "enchanted_book", "diamond_chestplate"):
            out.append({"stack": stack(item), "enchantment": "minecraft:" + name, "level": fact["max_level"]})
    sword = stack("iron_sword", enchantments={"sharpness": 1})
    for held, name, level in (
        (sword, "looting", 1), (sword, "looting", 0), (sword, "looting", 4), (sword, "sharpness", 2), (sword, "smite", 1),
        ({"id": "minecraft:air", "count": 1}, "mending", 1), ({"id": "minecraft:air", "count": 1}, "mending", 2),
        (stack("potion", potion_contents={"potion": "minecraft:healing"}), "sharpness", 1),
        (stack("shield", base_color="red"), "sharpness", 1), (stack("shield", base_color="red"), "unbreaking", 1),
        (stack("dirt", custom_name='"Soil"'), "mending", 1), (stack("carved_pumpkin", 3), "vanishing_curse", 1),
    ):
        out.append({"stack": held, "enchantment": "minecraft:" + name, "level": level})
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--oracle-dir", type=Path, required=True)
    parser.add_argument("--names-out", type=Path, default=ROOT / "fixtures/item-names-1.21.json")
    parser.add_argument("--vectors-out", type=Path, default=ROOT / "fixtures/anvil-result-vectors.json")
    args = parser.parse_args()
    directory = args.oracle_dir.resolve()

    with tempfile.TemporaryDirectory() as tmp:
        classpath = f"{tmp}:{directory}:{(directory / 'cp.txt').read_text().strip()}"
        env = {**os.environ, "JAVA_TOOL_OPTIONS": ""}
        subprocess.run(["javac", "-proc:none", *ASM, "-cp", classpath, "-d", tmp, str(ROOT / "tools/anvil_result_oracle.java")], check=True, env=env)

        def run(mode, inputs=None):
            out, source = Path(tmp) / "out.json", Path(tmp) / "in.json"
            source.write_text(json.dumps(inputs))
            subprocess.run(["java", *ASM, "--add-opens", "java.base/java.lang=ALL-UNNAMED", "-cp", classpath, "anvil_result_oracle",
                            mode, *([str(source)] if inputs else []), str(out)], check=True, cwd=tmp, stdout=subprocess.DEVNULL, env=env)
            return json.loads(out.read_text())

        names, results = run("names"), {"anvil": run("anvil", anvil()), "enchant": run("enchant", enchant())}

    def lines(rows):
        return "[\n" + ",\n".join(json.dumps(row, separators=(",", ":")) for row in rows) + "\n]"

    def table(value):
        return "{\n" + ",\n".join(f"{json.dumps(k)}:{json.dumps(v, separators=(',', ':'))}" for k, v in value.items()) + "\n}"

    source = json.dumps({"minecraft": "1.21", "generator": "tools/anvil_result_generate.py", "oracle": "tools/anvil_result_oracle.java"})
    args.names_out.write_text('{"source":' + source + "".join(f',"{name}":{table(value)}' for name, value in names.items()) + "}\n")
    args.vectors_out.write_text('{"source":' + source + "".join(f',"{name}":{lines(rows)}' for name, rows in results.items()) + "}\n")
    print({"items": len(names["items"]), **{name: len(rows) for name, rows in results.items()}})


if __name__ == "__main__":
    main()
