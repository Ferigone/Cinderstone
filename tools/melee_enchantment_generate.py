#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generate the vectors for enchantments in melee from the unchanged original classes.

    python3 tools/melee_enchantment_generate.py --oracle-dir /path/to/oracle

writes `fixtures/melee-enchantment-vectors.json`. The oracle directory is built by
tools/loot_oracle_setup.py and also holds the compiled tools/effect_trace_oracle.java; nothing in it
may be committed. The results come from tools/melee_enchantment_oracle.java. A second run reproduces
the file byte for byte.

Every row is {in, out}. A stack is [item, {enchantment: level}]. `f32` is the raw bits of a float
as a signed integer, `f64` the raw bits of a double as a signed decimal string.

    effects     {} -> the effect components of every enchantment by name
    protection  equipment by slot -> [[damage type, protection f32, immune]], all 47 types by name
    weapon      weapon, victims, falls -> per victim [damage of a base of 6, damage per fallen
                block of a base of 0, knockback of a base of 0.3, armor effectiveness of a base of
                0.7, [bonus of a mace per fall distance]], all f32
    attack      one Player.attack at full strength (`ticker` 100) or less. Attacker, victim and
                bystander have 1000 health; their random sources start at seed + 1, + 2 and + 3 and
                the one of the level at `seed`. out: players (health f32, velocity f64, fire ticks,
                fall distance f32, exhaustion f32, damage per slot or -1 when empty, impulse, next
                long), the sounds and the next long of the level
    fall        Player.causeFallDamage of `distance` at `y` -> [result, damage f32, impulse]

An impulse is [start height f64 or null, ignores fall damage, grace ticks, extra particles].

Differences from a live server: the level is a stub without other entities, and an item in the
bystander or victim is worn from the start.
"""
import argparse
import json
import os
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def protection():
    full = {"protection": 4, "fire_protection": 3, "blast_protection": 2, "projectile_protection": 1}
    sets = [
        {},
        {"chest": ["iron_chestplate", {"protection": 4, "unbreaking": 3, "thorns": 2}]},
        {"head": ["iron_helmet", {"fire_protection": 4, "blast_protection": 3}],
         "chest": ["iron_chestplate", {"projectile_protection": 4, "protection": 1}],
         "legs": ["iron_leggings", {"blast_protection": 4, "swift_sneak": 3}],
         "feet": ["iron_boots", {"feather_falling": 4, "protection": 2, "depth_strider": 3}]},
        {slot: [f"netherite_{piece}", full] for slot, piece in
         [("head", "helmet"), ("chest", "chestplate"), ("legs", "leggings"), ("feet", "boots")]},
        # Held armor protects from nothing, and boots count in any armor slot.
        {"mainhand": ["iron_boots", {"protection": 4, "feather_falling": 4}],
         "offhand": ["iron_chestplate", {"fire_protection": 4}]},
        {"head": ["iron_helmet", {"feather_falling": 3}], "feet": ["iron_boots", {"frost_walker": 2, "feather_falling": 1}]},
        {"head": ["iron_helmet", {"frost_walker": 1}], "mainhand": ["iron_boots", {"frost_walker": 1}]},
        {"mainhand": ["iron_sword", {"sharpness": 5}], "chest": ["iron_chestplate", {"protection": 255}]},
    ]
    return [{"equipment": worn} for worn in sets]


def weapon():
    stacks = [
        ["iron_sword", {}],
        ["iron_sword", {"sharpness": 5, "knockback": 2, "fire_aspect": 2, "looting": 3}],
        ["iron_sword", {"sharpness": 1, "smite": 5, "bane_of_arthropods": 3}],
        ["trident", {"impaling": 5, "sharpness": 3, "loyalty": 3}],
        ["mace", {"density": 5, "wind_burst": 3}],
        ["mace", {"density": 1, "breach": 4, "smite": 2}],
        ["mace", {"breach": 1, "knockback": 1, "bane_of_arthropods": 5}],
        ["diamond_axe", {"sharpness": 4, "efficiency": 5, "power": 5, "punch": 2}],
        ["stick", {"knockback": 255, "density": 255, "sharpness": 255, "breach": 255}],
    ]
    victims = ["minecraft:" + name for name in ("player", "zombie", "spider", "dolphin", "drowned", "phantom", "silverfish")]
    return [{"weapon": stack, "victims": victims, "falls": [0, 1.5, 1.75, 3, 3.3, 8, 12.25, 40.1]} for stack in stacks]


def attack():
    rows = []

    def hit(mainhand=None, worn=None, seeds=(1,), ticker=100, bystander=None, impulse=None, **attacker):
        victim_at = attacker.pop("victim_at", [0.5, 64, 2.5])
        victim_ground = attacker.pop("victim_ground", True)
        equipment = attacker.pop("armor", {})
        if mainhand:
            equipment = {"mainhand": mainhand, **equipment}
        for seed in seeds:
            row = {"seed": seed, "ticker": ticker,
                   "attacker": {"at": [0.5, 64, 0.5], "equipment": equipment, **attacker},
                   "victim": {"at": victim_at, "ground": victim_ground, "equipment": worn or {}},
                   "bystander": bystander or {"at": [1.25, 64, 2.75]}}
            if impulse is not None:
                row["impulse"] = impulse
            rows.append(row)

    thorns = {"chest": ["iron_chestplate", {"thorns": 3, "unbreaking": 2}], "feet": ["iron_boots", {"thorns": 2}],
              "head": ["golden_helmet", {"thorns": 1, "protection": 2}]}
    hit()
    hit(["iron_sword", {"sharpness": 3, "fire_aspect": 1}])
    # A fist and weapons against thorns, with several outcomes of the draws.
    hit(None, thorns, range(1, 9))
    hit(["iron_sword", {"fire_aspect": 2, "unbreaking": 3}], thorns, range(20, 28), bystander={"at": [1.25, 64, 2.75], "equipment": thorns})
    hit(["iron_axe", {"sharpness": 2, "unbreaking": 1}], thorns, range(40, 44), armor={"chest": ["diamond_chestplate", {"protection": 4}]})
    # Thorns in both hands, and in a slot that the enchantment does not belong to.
    hit(["iron_shovel", {}], {"mainhand": ["iron_chestplate", {"thorns": 3}], "offhand": ["iron_boots", {"thorns": 3}],
                              "legs": ["iron_leggings", {"thorns": 3}]}, range(60, 66))
    # A creative bystander takes nothing, but its thorns answer without wear.
    hit(["iron_sword", {"fire_aspect": 1}], None, range(80, 84),
        bystander={"at": [1.25, 64, 2.75], "creative": True, "equipment": {"chest": ["iron_chestplate", {"thorns": 3}]}})
    hit(["iron_sword", {"sharpness": 1}], thorns, (90, 91), ticker=4)
    # The mace: below and above the threshold, every step of the bonus, on and off the ground.
    air = {"at": [0.5, 65.25, 0.5], "ground": False}
    for fall in (1.5, 1.75, 3, 4.75, 5, 5.5, 8, 20.375):
        hit(["mace", {}], fall=fall, **air)
        hit(["mace", {"density": 4, "breach": 2, "unbreaking": 1}], thorns, (3, 4), fall=fall, **air)
    hit(["mace", {"density": 5}], fall=12, victim_ground=False, victim_at=[0.5, 64.5, 2.5], **air)
    hit(["mace", {"density": 5}], fall=12, ticker=3, **air)
    for at in ([0.5, 64, 5.75], [3.5, 65, 2.5], [0.5, 64, 6.25], [0.5, 64, 2.5], [-1.5, 63, 1.25]):
        hit(["mace", {}], fall=6, bystander={"at": at}, **air)
        hit(["mace", {}], fall=3, bystander={"at": at, "equipment": {"chest": ["netherite_chestplate", {}]}}, **air)
    # A chain of smashes keeps its lowest start.
    hit(["mace", {}], fall=2, impulse=70, **air)
    hit(["mace", {}], fall=2, impulse=64, **air)
    hit(["iron_sword", {"density": 5}], fall=4, **air)
    return rows


def fall():
    rows = [{"y": 64, "distance": distance, "impact": None, "ignore": False, "grace": 0} for distance in (3, 3.5, 10)]
    for grace in (0, 1, 40):
        for impact in (60.0, 64.0, 66.5, 67.5, 80.25):
            for distance in (2.5, 12):
                rows.append({"y": 64, "distance": distance, "impact": impact, "ignore": True, "grace": grace})
    rows.append({"y": 64, "distance": 12, "impact": 60.0, "ignore": False, "grace": 0})
    rows.append({"y": 64, "distance": 12, "impact": None, "ignore": True, "grace": 40})
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--oracle-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=ROOT / "fixtures/melee-enchantment-vectors.json")
    args = parser.parse_args()
    directory = args.oracle_dir.resolve()
    classpath = f"{directory}:{(directory / 'cp.txt').read_text().strip()}"
    subprocess.run(["javac", "-proc:none", "-nowarn", "-cp", classpath, "-d", str(directory), str(ROOT / "tools/melee_enchantment_oracle.java")], check=True)

    def run(mode, inputs):
        with tempfile.TemporaryDirectory() as tmp:
            source, out = Path(tmp) / "in.json", Path(tmp) / "out.json"
            source.write_text(json.dumps(inputs))
            done = subprocess.run(["java", "--add-exports", "java.base/jdk.internal.org.objectweb.asm=ALL-UNNAMED",
                                   "--add-opens", "java.base/java.lang=ALL-UNNAMED", "-cp", classpath,
                                   "melee_enchantment_oracle", mode, str(source), str(out)],
                                  cwd=tmp, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                  env={**os.environ, "JAVA_TOOL_OPTIONS": ""}, text=True)
            if done.returncode:
                raise SystemExit(f"oracle mode {mode} failed:\n{done.stdout[-6000:]}")
            return json.loads(out.read_text())

    lines = []
    for name, inputs in [("effects", [{}]), ("protection", protection()), ("weapon", weapon()), ("attack", attack()), ("fall", fall())]:
        rows = [json.dumps({"in": i, "out": o}, separators=(",", ":")) for i, o in zip(inputs, run(name, inputs), strict=True)]
        lines.append(f'"{name}":[\n' + ",\n".join(rows) + "\n]")
    args.out.write_text("{\n" + ",\n".join(lines) + "\n}\n")
    print(args.out, args.out.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
