#!/usr/bin/env python3
"""Generate the block-breaking facts and vectors from the unchanged original classes.

    python3 tools/block_break_generate.py --oracle-dir /path/to/oracle

writes

* `fixtures/block-break-facts-1.21.json`: hardness, drop tool, loot table, experience range and
  overridden destroy callbacks of every block, and the items with their own mining rules;
* `fixtures/block-break-vectors.json`: destroy speeds of every block for every tool, modified
  speeds, durability runs with their random draws and complete digging sessions.

The oracle directory is built by tools/loot_oracle_setup.py; nothing in it may be committed. The
results come from tools/block_break_oracle.java, which runs ServerPlayerGameMode, Block, ItemStack
and Player unchanged over a scripted player and a recording level. The recording level performs no
neighbour updates: cascades belong to the world planner and are not part of these vectors.
"""
import argparse
import json
import os
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
P = [1, 64, 0]
Q = [0, 64, 1]
MAX_DAMAGE = {"wooden_pickaxe": 59, "diamond_pickaxe": 1561, "shears": 238, "iron_sword": 250}


def stack(item, count=1, damage=None, enchantments=None, **components):
    out = {"id": "minecraft:" + item, "count": count}
    parts = {"minecraft:" + k: v for k, v in components.items()}
    if enchantments:
        parts["minecraft:enchantments"] = {"levels": {"minecraft:" + k: v for k, v in enchantments.items()}}
    if damage is not None:
        parts["minecraft:damage"] = damage
    if parts:
        out["components"] = parts
    return out


def block(name, **properties):
    return {"name": "minecraft:" + name, "properties": {k: str(v).lower() for k, v in properties.items()}}


def tick(n=1):
    return {"op": "tick", "n": n}


def dig(op, pos=P):
    return {"op": op, "pos": pos}


def change(**fields):
    return {"op": "player", **fields}


TRACES = []


def trace(name, state, steps, tool=None, seeds=(1,), **fields):
    """One digging session per seed. `state` is the block at P."""
    for seed in seeds:
        scenario = {
            "name": name if len(seeds) == 1 else f"{name}#{seed}",
            "seed": seed,
            "world_seed": 1234 + seed,
            "blocks": [[P, state if isinstance(state, dict) else "minecraft:" + state]] + fields.get("more", []),
            "steps": steps,
        }
        if tool is not None:
            scenario["items"] = {"0": tool}
        scenario.update({k: v for k, v in fields.items() if k != "more"})
        TRACES.append(scenario)


def mined(ticks):
    return [dig("start"), tick(ticks), dig("stop"), tick(1)]


PICK = stack("diamond_pickaxe")
SILK = stack("diamond_pickaxe", enchantments={"silk_touch": 1})
FORTUNE = [stack("diamond_pickaxe", enchantments={"fortune": n}) for n in (1, 2, 3)]
SHEARS = stack("shears")


def scenarios():
    # Tool requirement: the same block with and without a correct tool.
    trace("stone/hand", "stone", mined(150))
    trace("stone/hand-early", "stone", [dig("start"), tick(103), dig("stop"), tick(60)])
    trace("stone/diamond", "stone", mined(6), PICK, seeds=(1, 2, 3))
    trace("stone/silk", "stone", mined(6), SILK)
    trace("stone/wooden", "stone", mined(23), stack("wooden_pickaxe"))
    trace("stone/shovel", "stone", mined(150), stack("diamond_shovel"))
    trace("obsidian/iron", "obsidian", mined(900), stack("iron_pickaxe"))
    trace("obsidian/diamond", "obsidian", mined(188), PICK)
    trace("bedrock/diamond", "bedrock", mined(40), PICK)
    # Fortune, Silk Touch and ore experience.
    for ore in ("coal_ore", "iron_ore", "copper_ore", "gold_ore", "lapis_ore", "diamond_ore", "emerald_ore",
                "nether_quartz_ore", "nether_gold_ore", "deepslate_diamond_ore"):
        trace(f"{ore}/plain", ore, mined(20), PICK, seeds=(1, 2))
        trace(f"{ore}/fortune3", ore, mined(20), FORTUNE[2], seeds=(3, 4))
    trace("diamond_ore/fortune1", "diamond_ore", mined(20), FORTUNE[0], seeds=(5, 6, 7))
    trace("diamond_ore/fortune2", "diamond_ore", mined(20), FORTUNE[1], seeds=(5, 6, 7))
    trace("diamond_ore/silk", "diamond_ore", mined(20), SILK)
    trace("diamond_ore/hand", "diamond_ore", mined(300))
    trace("redstone_ore/diamond", "redstone_ore", mined(20), PICK, seeds=(1, 2))
    trace("sculk/hand", "sculk", mined(20))
    trace("sculk/silk", "sculk", mined(20), SILK)
    # Chance and count tables.
    trace("gravel/hand", "gravel", mined(18), seeds=range(1, 13))
    trace("gravel/fortune3", "gravel", mined(18), stack("diamond_shovel", enchantments={"fortune": 3}), seeds=(1, 2))
    trace("gravel/silk", "gravel", mined(4), stack("diamond_shovel", enchantments={"silk_touch": 1}))
    trace("oak_leaves/hand", "oak_leaves", mined(6), seeds=range(1, 13))
    trace("oak_leaves/shears", "oak_leaves", mined(1), SHEARS, seeds=(1, 2))
    trace("oak_leaves/hoe-fortune3", "oak_leaves", mined(1), stack("diamond_hoe", enchantments={"fortune": 3}), seeds=range(1, 7))
    trace("glowstone/hand", "glowstone", mined(9), seeds=(1, 2))
    trace("glowstone/fortune3", "glowstone", mined(9), FORTUNE[2], seeds=(1, 2))
    trace("clay/hand", "clay", mined(18))
    trace("melon/fortune3", "melon", mined(30), stack("diamond_axe", enchantments={"fortune": 3}), seeds=(1, 2))
    trace("bookshelf/axe", "bookshelf", mined(8), stack("diamond_axe"))
    trace("glass/hand", "glass", mined(9))
    trace("glass/silk", "glass", mined(9), SILK)
    trace("infested_stone/silk", "infested_stone", mined(3), SILK)
    trace("grass_block/hand", "grass_block", mined(18))
    trace("snow/layers", block("snow", layers=5), mined(4), stack("diamond_shovel"))
    trace("slab/double", block("oak_slab", type="double", waterlogged=False), mined(60))
    trace("chest/hand", "chest", mined(75))
    # Water keeps its place when a waterlogged block goes.
    trace("slab/waterlogged", block("oak_slab", type="bottom", waterlogged=True), mined(60))
    # Blocks that break on the first hit; only shears wear on them.
    trace("torch/instant", "torch", [dig("start"), tick(2)], PICK)
    trace("short_grass/instant", "short_grass", [dig("start"), tick(2)], seeds=range(1, 9))
    trace("short_grass/shears", "short_grass", [dig("start"), tick(2)], SHEARS)
    trace("cobweb/shears", "cobweb", mined(8), SHEARS)
    trace("cobweb/sword", "cobweb", mined(8), stack("iron_sword"))
    trace("wool/shears", "white_wool", mined(5), SHEARS)
    # Wear, breaking and Unbreaking.
    trace("wear/last-use", "stone", mined(23), stack("wooden_pickaxe", damage=58))
    trace("wear/shears-last-use", "oak_leaves", mined(1), stack("shears", damage=237))
    trace("wear/unbreaking3", "stone", mined(6), stack("diamond_pickaxe", enchantments={"unbreaking": 3}), seeds=range(1, 7))
    trace("wear/sword", "stone", mined(150), stack("iron_sword"))
    trace("wear/sword-last-use", "stone", mined(150), stack("iron_sword", damage=249))
    trace("wear/unbreakable", "stone", mined(6), stack("diamond_pickaxe", unbreakable={}))
    # The two-phase destroy: released early, finished by the server clock.
    trace("delayed/finish", "stone", [dig("start"), tick(10), dig("stop"), tick(30)], stack("wooden_pickaxe"))
    trace("delayed/second-block", "stone", [dig("start"), tick(10), dig("stop"), dig("start", Q), tick(30)],
          stack("wooden_pickaxe"), more=[[Q, "minecraft:dirt"]])
    trace("delayed/gone", "stone", [dig("start"), tick(3), dig("stop"), change(blocks=[[P, "minecraft:air"]]), tick(4)], stack("wooden_pickaxe"))
    trace("threshold/below", "stone", [dig("start"), tick(14), dig("stop"), tick(10)], stack("wooden_pickaxe"))
    trace("threshold/above", "stone", [dig("start"), tick(15), dig("stop"), tick(10)], stack("wooden_pickaxe"))
    # Session changes.
    trace("abort", "stone", [dig("start"), tick(4), dig("abort"), tick(4)], PICK)
    trace("abort/mismatch", "stone", [dig("start"), tick(4), dig("abort", Q), tick(4)], PICK)
    trace("restart", "stone", [dig("start"), tick(2), dig("start", Q), tick(8), dig("stop", Q), dig("stop"), tick(4)], PICK,
          more=[[Q, "minecraft:cobblestone"]])
    trace("stop/without-start", "stone", [dig("stop"), tick(2)], PICK)
    trace("air", "air", [dig("start"), tick(3), dig("stop"), tick(1)], PICK)
    trace("vanished", "stone", [dig("start"), tick(2), change(blocks=[[P, "minecraft:air"]]), tick(2)], PICK)
    trace("switch-tool", "stone", [dig("start"), tick(3), change(selected=1), tick(3), dig("stop"), tick(1)], PICK)
    trace("too-far", "stone", [dig("start"), tick(3)], PICK, position=[7.5, 64.0, 0.5])
    trace("too-high", "air", [dig("start", [1, 320, 0]), tick(3)], PICK, position=[0.5, 319.0, 0.5])
    trace("protected", "stone", [dig("start"), tick(3), dig("stop"), tick(1)], PICK, protected=[P])
    trace("no-tile-drops", "diamond_ore", mined(20), FORTUNE[2], seeds=(1, 2), do_tile_drops=False)
    # Conditions that change the speed inside one session.
    trace("haste", "stone", mined(4), PICK, effects={"minecraft:haste": 1})
    trace("jump", "stone", [dig("start"), tick(2), change(on_ground=False), tick(4), change(on_ground=True), tick(1), dig("stop"), tick(1)], PICK)
    trace("efficiency/held-late", "stone", [change(items={"0": stack("diamond_pickaxe", enchantments={"efficiency": 5})}), dig("start"), tick(3), dig("stop"), tick(1)])
    # Other game modes.
    trace("creative/stone", "stone", [dig("start"), tick(2)], PICK, mode="creative")
    trace("creative/chest", "chest", [dig("start"), tick(2)], mode="creative")
    trace("creative/sword", "stone", [dig("start"), tick(2)], stack("iron_sword"), mode="creative")
    trace("creative/mace", "stone", [dig("start"), tick(2)], stack("mace"), mode="creative")
    trace("creative/trident", "stone", [dig("start"), tick(2)], stack("trident"), mode="creative")
    trace("survival/trident", "oak_leaves", mined(6), stack("trident"))
    trace("adventure/refused", "stone", [dig("start"), tick(2), dig("stop"), tick(1)], PICK, mode="adventure")
    can_break = {"predicates": [{"blocks": "minecraft:stone"}, {"blocks": "#minecraft:leaves", "state": {"persistent": "false"}}]}
    trace("adventure/can-break", "stone", mined(6), stack("diamond_pickaxe", can_break=can_break), mode="adventure")
    trace("adventure/can-break-tag", "oak_leaves", mined(6), stack("diamond_pickaxe", can_break=can_break), mode="adventure")
    trace("adventure/can-break-state", block("oak_leaves", persistent=True), mined(6), stack("diamond_pickaxe", can_break=can_break), mode="adventure")
    trace("adventure/can-break-other", "dirt", mined(6), stack("diamond_pickaxe", can_break=can_break), mode="adventure")
    trace("spectator", "stone", [dig("start"), tick(2), dig("stop"), tick(1)], PICK, mode="spectator")
    trace("mode-change", "stone", [dig("start"), tick(2), change(mode="creative"), dig("stop"), tick(8)], PICK)
    return TRACES


def modifiers():
    out = []
    for name in ("stone", "obsidian", "oak_log", "dirt", "cobweb", "oak_leaves"):
        for item in ("", "wooden_pickaxe", "diamond_pickaxe", "golden_axe", "netherite_shovel", "shears", "iron_sword"):
            for fields in (
                {},
                {"on_ground": False},
                {"eyes_in_water": True},
                {"effects": {"minecraft:haste": 0}},
                {"effects": {"minecraft:haste": 1, "minecraft:conduit_power": 3}},
                {"effects": {"minecraft:conduit_power": 0}},
                {"effects": {"minecraft:mining_fatigue": 0}},
                {"effects": {"minecraft:mining_fatigue": 1}},
                {"effects": {"minecraft:mining_fatigue": 2}},
                {"effects": {"minecraft:mining_fatigue": 3, "minecraft:haste": 1}},
                {"on_ground": False, "eyes_in_water": True, "effects": {"minecraft:haste": 0}},
            ):
                row = {"block": "minecraft:" + name, **fields}
                if item:
                    row["items"] = {"0": stack(item)}
                out.append(row)
            if item in ("diamond_pickaxe", "golden_axe"):
                for level in range(1, 6):
                    out.append({"block": "minecraft:" + name, "items": {"0": stack(item, enchantments={"efficiency": level})}})
                out.append({"block": "minecraft:" + name, "on_ground": False, "eyes_in_water": True,
                            "items": {"0": stack(item, enchantments={"efficiency": 5}),
                                      "39": stack("diamond_helmet", enchantments={"aqua_affinity": 1})}})
    return out


def durability():
    out = []
    for item, limit in MAX_DAMAGE.items():
        for damage in (None, limit - 3):
            for level in (0, 1, 2, 3):
                for seed in (1, 77):
                    out.append({"seed": seed, "amount": 1, "uses": 12,
                                "stack": stack(item, damage=damage, enchantments={"unbreaking": level} if level else None)})
    for amount in (0, 2, 5):
        out.append({"seed": 5, "amount": amount, "uses": 6, "stack": stack("diamond_pickaxe", enchantments={"unbreaking": 2})})
    out.append({"seed": 5, "amount": 1, "uses": 8, "stack": stack("diamond_helmet", enchantments={"unbreaking": 3})})
    out.append({"seed": 5, "amount": 1, "uses": 3, "stack": stack("diamond_pickaxe", unbreakable={})})
    out.append({"seed": 5, "amount": 1, "uses": 3, "stack": stack("stick", count=4)})
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--oracle-dir", type=Path, required=True)
    parser.add_argument("--facts-out", type=Path, default=ROOT / "fixtures/block-break-facts-1.21.json")
    parser.add_argument("--vectors-out", type=Path, default=ROOT / "fixtures/block-break-vectors.json")
    args = parser.parse_args()
    directory = args.oracle_dir.resolve()
    classpath = f"{directory}:{(directory / 'cp.txt').read_text().strip()}"

    def run(mode, inputs=None):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out.json"
            command = ["java", "--add-exports", "java.base/jdk.internal.org.objectweb.asm=ALL-UNNAMED",
                       "--add-opens", "java.base/java.lang=ALL-UNNAMED", "-cp", classpath, "block_break_oracle", mode]
            if inputs is not None:
                source = Path(tmp) / "in.json"
                source.write_text(json.dumps(inputs))
                command.append(str(source))
            subprocess.run([*command, str(out)], check=True, cwd=tmp, stdout=subprocess.DEVNULL,
                           env={**os.environ, "JAVA_TOOL_OPTIONS": ""})
            return json.loads(out.read_text())

    sets = {"modifiers": modifiers(), "durability": durability(), "trace": scenarios()}
    with ThreadPoolExecutor(3) as pool:
        facts = pool.submit(run, "facts")
        speeds = pool.submit(run, "speeds")
        results = {name: pool.submit(run, name, inputs) for name, inputs in sets.items()}
        facts, speeds = facts.result(), speeds.result()
        results = {name: future.result() for name, future in results.items()}

    def lines(rows):
        return "[\n" + ",\n".join(json.dumps(row, separators=(",", ":")) for row in rows) + "\n]"

    source = {"minecraft": "1.21", "generator": "tools/block_break_generate.py", "oracle": "tools/block_break_oracle.java"}
    args.facts_out.write_text(
        '{"source":' + json.dumps(source) + ',"item_entity_height_bits":' + str(facts["item_entity_height_bits"])
        + ',"items":' + json.dumps(facts["items"], separators=(",", ":")) + ',"blocks":' + lines(facts["blocks"]) + "}\n")
    paired = {name: [{"in": i, "out": o} for i, o in zip(inputs, results[name], strict=True)] for name, inputs in sets.items()}
    args.vectors_out.write_text(
        '{"source":' + json.dumps(source) + ',"speeds":' + lines(speeds)
        + "".join(f',"{name}":{lines(rows)}' for name, rows in paired.items()) + "}\n")
    print({"blocks": len(facts["blocks"]), "speeds": len(speeds), **{k: len(v) for k, v in paired.items()}})


if __name__ == "__main__":
    main()
