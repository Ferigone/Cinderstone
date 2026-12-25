#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generate the effect, attribute and potion vectors from the unchanged original classes.

    python3 tools/effect_trace_generate.py --oracle-dir /path/to/oracle

writes `fixtures/effect-trace-vectors.json`. The oracle directory is built by
tools/loot_oracle_setup.py; nothing in it may be committed. The results come from
tools/effect_trace_oracle.java, which builds a real ServerPlayer with its own constructor and
runs its own tick() and doTick(). A second run reproduces the file byte for byte.

Number formats: `f32` is the raw bits of a float as a signed integer, `f64` the raw bits of a
double as a signed decimal string. Effects, attributes and particles are registry ids. `flags` is
1 ambient, 2 visible, 4 icon and, in packets only, 8 blend. `op` is 0 add_value,
1 add_multiplied_base, 2 add_multiplied_total.

    effects          {id, key, category, color, instantaneous, blend, sound?, particle,
                      particle_id, argb: [plain, ambient] or null,
                      modifiers: [[attribute, modifier id, f64 at amplifier 0, op]]}
    potions          [id, key, [[effect, duration, amplifier, flags]]]
    foods            {item, nutrition, saturation f32, always, ticks, converts_to: [item, count]
                      or null, effects: [[effect, duration, amplifier, flags, probability f32]]}
    attributes       {id, key, default, min, max (f64), synced, player_base f64 or null}
    equipment        [item, enchantment or null, level or 0, slot,
                      [[attribute, modifier id, f64, op]]], in the order the item reports them
    attribute_maths  {attribute, steps, out}: one AttributeInstance. A step is ["base", f64],
                     ["transient" | "permanent" | "replace", modifier id, f64, op] or
                     ["remove", modifier id]; its output is [done, value f64], where `done` is
                     false for a refused duplicate and for removing an absent modifier
    resistance       {type, amplifier?, amount, damage f32 (getDamageAfterMagicAbsorb), result,
                     health f32, exhaustion f32}: one hurt() on a fresh player
    traces           {name, start values, steps, start, rows}

A trace starts at health 20, food 20, saturation 5 and exhaustion 0 unless the scenario sets
other values, on the ground, in survival, at normal difficulty and at tick count 0. Natural
regeneration is off unless `natural_regeneration` is true. Steps:

    add      addEffect: effect, duration 200, amplifier 0, ambient false, visible true,
             icon = visible
    instant  applyInstantenousEffect(source, source, player, amplifier, scale); the source is
             the player itself with `by_self`, otherwise null
    remove, clear     removeEffect, removeAllEffects
    set      health, absorption, food, saturation, exhaustion through their setters
    hurt     type, amount, without an attacker
    equip    setItemSlot: slot, item (absent = empty)
    tick     n ticks

Every step gives one row, `tick` gives n rows:

    r   returned boolean of add, remove, clear and hurt
    a   active effects after the step: [effect, amplifier, duration, flags] plus, when effects
        are hidden, a fifth element [[amplifier, duration, flags], ...], strongest first
    s   [health f32, absorption f32, food, saturation f32, exhaustion f32], only when changed;
        `start` holds the first one
    v   [[attribute, f64 value]] for attributes whose value changed; before the first row all
        are at player_base
    l   ordered log, only when not empty:
        ["added", effect, amplifier, duration], ["updated", effect, amplifier, duration,
        refresh], ["removed", effect]: the onEffect callbacks, logged on entry
        ["hurt", damage type, f32, result], ["heal", f32]: logged on entry
        ["damage_event", damage type], ["entity_event", id], ["sound", key]
        ["send_effect", effect, amplifier, duration, flags], ["send_remove", effect]
        ["send_health", f32, food, saturation f32]
        ["send_attributes", [[attribute, base f64, [[modifier id, f64, op]]]]], sorted by
        attribute, then by operation and modifier id
        ["send_data", [[index, value]]]: entity data, floats as f32, particles as
        [[particle id, ARGB?]]
        ["send", packet class]: any other packet to the player

One tick is ServerEntity.sendChanges, then the tick count, ServerPlayer.tick and
ServerPlayer.doTick, which is the order of the server loop; so attributes and entity data changed
by a tick are sent in a later row. That is the next row when entity data changed too, otherwise
ServerEntity looks only every second tick (first, third, ... tick of a trace).

Differences from a live server: the level is a stub (stone below y = 64, no other entities, no
villages), and the active effects are iterated by registry id, because the original iterates a
HashMap by identity hash, which changes from run to run.
"""
import argparse
import hashlib
import json
import os
import random
import struct
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INFINITE = -1
TRACES = []


def trace(name, *steps, **start):
    flat = []
    for step in steps:
        flat.extend(step if isinstance(step, list) else [step])
    TRACES.append({"name": name, **start, "steps": flat})


def add(effect, duration=200, amplifier=0, **fields):
    return {"op": "add", "effect": "minecraft:" + effect, "duration": duration, "amplifier": amplifier, **fields}


def remove(effect):
    return {"op": "remove", "effect": "minecraft:" + effect}


def instant(effect, amplifier, scale, **fields):
    return {"op": "instant", "effect": "minecraft:" + effect, "amplifier": amplifier, "scale": scale, **fields}


def tick(n=1):
    return {"op": "tick", "n": n}


def hurt(amount, kind="magic"):
    return {"op": "hurt", "type": "minecraft:" + kind, "amount": amount}


def equip(slot, item=None, **components):
    out = {"op": "equip", "slot": slot}
    if item:
        out["item"] = {"id": "minecraft:" + item, "count": 1}
        if components:
            out["item"]["components"] = {"minecraft:" + k: v for k, v in components.items()}
    return out


def assign(**fields):
    return {"op": "set", **fields}


CLEAR = {"op": "clear"}


def scenarios(effects):
    # Every effect once: attributes, particles and entity flags, and the natural end.
    for effect in effects:
        trace(f"each/{effect}", add(effect, 3), tick(5))
    # Stacking and hidden effects.
    trace("stack/stronger-shorter", add("speed", 30), tick(2), add("speed", 8, 1), tick(30))
    trace("stack/three-deep", add("speed", 40), add("speed", 24, 1), add("speed", 10, 3), tick(42))
    trace("stack/stronger-longer", add("speed", 5), add("speed", 9, 1), tick(11))
    trace("stack/equal-longer", add("speed", 5, 1), tick(2), add("speed", 9, 1), tick(11))
    trace("stack/equal-shorter", add("speed", 9, 1), add("speed", 5, 1), tick(11))
    trace("stack/weaker-shorter", add("speed", 9, 1), tick(1), add("speed", 5, 0), tick(10))
    trace("stack/weaker-longer", add("speed", 6, 2), add("speed", 14, 0), add("speed", 10, 1), tick(16))
    trace("stack/hidden-also-over", add("speed", 12), add("speed", 5, 1), add("speed", 20, 1), tick(22))
    trace("stack/flags", add("speed", 9, 1, ambient=True), add("speed", 5, 1), tick(1),
          add("speed", 4, 0, visible=False), tick(1), add("speed", 4, 0, visible=False, icon=True), tick(8))
    trace("stack/ambient-mix", add("speed", 6, ambient=True), tick(2), add("haste", 3), tick(6))
    trace("infinite/plain", add("speed", INFINITE), tick(4), add("speed", 600), tick(1), remove("speed"), tick(2))
    trace("infinite/hidden", add("speed", INFINITE), add("speed", 4, 1), tick(6), add("speed", INFINITE, 2), tick(2))
    trace("infinite/replaces-finite", add("speed", 5), add("speed", INFINITE), tick(7))
    trace("infinite/regeneration", add("regeneration", INFINITE, 1), tick(60), health=10.0)
    # Repeated update packets while the duration passes multiples of 600.
    trace("resend/600", add("luck", 602), tick(4))
    trace("resend/1200", add("luck", 1202), tick(4))
    trace("resend/exact", add("luck", 600), tick(2), add("luck", 601), tick(2))
    trace("resend/hidden", add("luck", 604), add("luck", 602, 1), tick(4))
    trace("resend/long", add("night_vision", 1300), tick(720))
    # Periodic effects. 32 behaves like 0 because Java masks the shift; 6 has interval 0.
    for amplifier, ticks in ((0, 104), (1, 54), (4, 24), (6, 12), (32, 104)):
        trace(f"regeneration/{amplifier}", add("regeneration", ticks, amplifier), tick(ticks + 1), health=8.0)
        trace(f"poison/{amplifier}", add("poison", ticks, amplifier), tick(ticks + 1))
        trace(f"wither/{amplifier}", add("wither", ticks, amplifier), tick(ticks + 1))
    trace("regeneration/full", add("regeneration", 10, 4), tick(11), health=18.5)
    trace("poison/floor", add("poison", 60, 2), tick(61), health=2.5)
    trace("poison/regeneration", add("poison", 60, 1), add("regeneration", 60, 1), tick(61), health=10.0)
    trace("wither/absorption", add("absorption", 60), add("wither", 60, 3), tick(61))
    # Food.
    trace("hunger/0", add("hunger", 30), tick(32), exhaustion=3.9)
    trace("hunger/4", add("hunger", 60, 4), tick(62), exhaustion=3.0, saturation=0.5)
    trace("hunger/peak", add("hunger", 5, 255), tick(8), food=6, saturation=0.0)
    trace("saturation/0", add("saturation", 1), tick(3), food=5, saturation=0.0)
    trace("saturation/3", add("saturation", 7, 3), tick(9), food=5, saturation=0.0)
    trace("saturation/instant", instant("saturation", 1, 0.5), tick(2), food=10, saturation=1.0)
    trace("food/natural-regeneration", add("hunger", 40, 9), tick(60), add("health_boost", 60, 1), tick(30),
          natural_regeneration=True, health=17.0)
    trace("food/slow-regeneration", add("regeneration", 60), tick(170), natural_regeneration=True, health=12.0, food=19,
          saturation=0.0)
    # Instant health and damage.
    for amplifier in (0, 1, 2):
        trace(f"instant_health/add-{amplifier}", add("instant_health", 1, amplifier), tick(3), health=3.0)
        for scale in (1.0, 0.5, 0.1):
            trace(f"instant_health/apply-{amplifier}-{scale}", instant("instant_health", amplifier, scale), tick(2), health=3.0)
    # No trace kills the player: death belongs to other owners.
    for amplifier in (0, 1):
        trace(f"instant_damage/add-{amplifier}", add("instant_damage", 1, amplifier), tick(3))
        for scale in (1.0, 0.5, 0.1):
            trace(f"instant_damage/apply-{amplifier}-{scale}", instant("instant_damage", amplifier, scale), tick(2))
    trace("instant_health/repeat", add("instant_health", 3), tick(5), health=1.0)
    trace("instant_damage/repeat", add("instant_damage", 14), tick(16))
    trace("instant_health/shift", add("instant_health", 1, 29), tick(1), add("instant_health", 1, 32), tick(2), health=3.0)
    trace("instant_damage/shift", add("instant_damage", 1, 29), tick(22), add("instant_damage", 1, 32), tick(2))
    trace("instant_damage/by-self", instant("instant_damage", 0, 1.0, by_self=True), tick(2))
    trace("instant_damage/resisted", add("resistance", 40, 1), instant("instant_damage", 1, 1.0), tick(2))
    # Absorption.
    trace("absorption/worn-off", add("absorption", 100, 1), tick(2), hurt(3.0), tick(12), hurt(7.0), tick(3))
    trace("absorption/expires", add("absorption", 5, 1), tick(1), hurt(3.0), tick(6))
    trace("absorption/renewed", add("absorption", 60, 1), tick(1), hurt(5.0), add("absorption", 40, 0), tick(1),
          add("absorption", 80, 1), tick(1), add("absorption", 20, 3), tick(22))
    trace("absorption/removed", add("absorption", 60), tick(1), remove("absorption"), tick(2))
    trace("absorption/overflow", add("absorption", 60), assign(absorption=50.0), tick(1))
    # Maximum health.
    trace("health_boost/removed-full", add("health_boost", 100, 1), tick(1), assign(health=28.0), tick(1),
          remove("health_boost"), tick(2))
    trace("health_boost/expires", add("health_boost", 6, 4), add("instant_health", 1, 3), tick(8))
    trace("health_boost/below", add("health_boost", 4), tick(6), health=11.0)
    trace("health_boost/promoted", add("health_boost", 12, 0), add("health_boost", 5, 2), assign(health=32.0), tick(14))
    # Attribute values at several amplifiers, alone and together.
    for effect in ("speed", "slowness", "haste", "mining_fatigue", "strength", "weakness", "jump_boost", "luck", "unluck"):
        trace(f"value/{effect}", add(effect, 9), add(effect, 9, 1), add(effect, 9, 3), add(effect, 9, 9), tick(1), remove(effect), tick(1))
    trace("value/speed-and-slowness", add("speed", 9, 1), add("slowness", 5, 2), tick(11))
    trace("value/haste-and-fatigue", add("mining_fatigue", 9, 2), add("haste", 5, 1), tick(11))
    trace("value/strength-and-weakness", add("weakness", 5), add("strength", 9), tick(11))
    # Removal.
    trace("remove/one", add("speed"), add("haste"), tick(1), remove("speed"), remove("speed"), tick(2))
    trace("remove/with-hidden", add("speed", 100), add("speed", 50, 1), remove("speed"), tick(2))
    trace("remove/all", add("speed"), add("health_boost"), add("absorption"), add("invisibility"), add("glowing"),
          tick(2), assign(health=24.0), CLEAR, CLEAR, tick(2))
    # The totem clears the effects inside a wither tick, which ends that tick's iteration.
    trace("totem/wither", equip("offhand", "totem_of_undying"), add("speed", 60), add("wither", 80), add("luck", 60), tick(60), health=1.0)
    trace("fire_resistance", add("fire_resistance", 3), hurt(4.0, "lava"), hurt(4.0), tick(4), hurt(5.0, "lava"), tick(1))
    # Equipment: found one tick after the change.
    trace("equipment/turtle-helmet", equip("head", "turtle_helmet"), tick(3), equip("head"), tick(3))
    trace("equipment/swap", equip("mainhand", "diamond_sword"), tick(2),
          equip("mainhand", "diamond_pickaxe", enchantments={"levels": {"minecraft:efficiency": 5}}), tick(2),
          equip("offhand", "diamond_sword"), equip("mainhand"), tick(2))
    trace("equipment/armour-and-effect", add("speed", 6), equip("feet", "netherite_boots", enchantments={
          "levels": {"minecraft:depth_strider": 3, "minecraft:blast_protection": 4}}), equip("legs", "diamond_leggings", enchantments={
              "levels": {"minecraft:swift_sneak": 3, "minecraft:fire_protection": 4}}), tick(4), equip("legs", "iron_leggings"), tick(4),
          equip("feet"), tick(2))
    return TRACES


def bits(value):
    return str(struct.unpack("<q", struct.pack("<d", value))[0])


# Path names in two namespaces: more than twelve per operation makes the original map grow.
NAMES = [f"minecraft:effect.{n}" for n in ("speed", "haste", "luck", "health_boost")] \
    + ["minecraft:sprinting", "minecraft:armor.boots", "minecraft:base_attack_damage"] \
    + [f"test:m{n}" for n in range(18)]
RANGES = {
    "generic.movement_speed": 0.3, "generic.max_health": 12.0, "generic.knockback_resistance": 0.4,
    "generic.luck": 700.0, "generic.gravity": 0.6, "generic.attack_damage": 5.0, "player.block_break_speed": 2.0,
    "generic.scale": 3.0,
}


def maths():
    out = []
    for index, (name, size) in enumerate(list(RANGES.items()) * 3):
        rng = random.Random(5600 + index)
        steps = []
        # The later rounds concentrate on one operation so that its map passes its first resize.
        weights = [(1, 1, 1), (8, 1, 1), (1, 1, 5)][index // len(RANGES)]
        for _ in range(40):
            roll = rng.random()
            modifier = NAMES[int(rng.random() * len(NAMES))]
            if roll < 0.08:
                steps.append(["base", bits((rng.random() * 2 - 0.5) * size)])
            elif roll < 0.28:
                steps.append(["remove", modifier])
            else:
                kind = "transient" if roll < 0.55 else "permanent" if roll < 0.8 else "replace"
                pick = rng.random() * sum(weights)
                operation = 0 if pick < weights[0] else 1 if pick < weights[0] + weights[1] else 2
                amount = (rng.random() * 2 - 0.8) * (size if operation == 0 else 0.7)
                # Half of the amounts are widened floats, as in the original tables.
                if rng.random() < 0.5:
                    amount = struct.unpack("<f", struct.pack("<f", amount))[0]
                steps.append([kind, modifier, bits(amount), operation])
        out.append({"attribute": "minecraft:" + name, "steps": steps})
    out.append({"attribute": "minecraft:generic.max_health", "steps": [
        ["base", bits(float("inf"))], ["transient", "test:zero", bits(-1.0), 2], ["remove", "test:zero"],
        ["base", bits(float("nan"))], ["base", bits(-5.0)], ["base", bits(1e300)], ["base", bits(1.0)],
        ["transient", "test:huge", bits(1e308), 1], ["replace", "test:huge", bits(-3.0), 2]]})
    return out


def resistance():
    out = []
    for kind in ("magic", "player_attack", "out_of_world"):
        out.append({"type": "minecraft:" + kind, "amount": 10.0})
        out.extend({"type": "minecraft:" + kind, "amplifier": n, "amount": 10.0} for n in range(6))
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--oracle-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=ROOT / "fixtures/effect-trace-vectors.json")
    args = parser.parse_args()
    directory = args.oracle_dir.resolve()
    classpath = f"{directory}:{(directory / 'cp.txt').read_text().strip()}"

    def run(mode, inputs=None):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out.json"
            command = ["java", "--add-exports", "java.base/jdk.internal.org.objectweb.asm=ALL-UNNAMED",
                       "--add-opens", "java.base/java.lang=ALL-UNNAMED", "-cp", classpath, "effect_trace_oracle", mode]
            if inputs is not None:
                source = Path(tmp) / "in.json"
                source.write_text(json.dumps(inputs))
                command.append(str(source))
            # The bootstrap sends both output streams to the log, stack traces included.
            done = subprocess.run([*command, str(out)], cwd=tmp, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                  env={**os.environ, "JAVA_TOOL_OPTIONS": ""}, text=True)
            if done.returncode:
                raise SystemExit(f"oracle mode {mode} failed:\n{done.stdout[-6000:]}")
            return json.loads(out.read_text())

    facts = run("facts")
    names = [row["key"].removeprefix("minecraft:") for row in facts["effects"]]
    sets = {"attributes": maths(), "resistance": resistance(), "trace": scenarios(names)}
    with ThreadPoolExecutor(2) as pool:
        futures = {name: pool.submit(run, name, inputs) for name, inputs in sets.items()}
        results = {name: future.result() for name, future in futures.items()}

    def paired(name, merge):
        return [merge(i, o) for i, o in zip(sets[name], results[name], strict=True)]

    tables = {
        **facts,
        "attribute_maths": paired("attributes", lambda i, o: {**i, "out": o}),
        "resistance": paired("resistance", lambda i, o: {**i, **o}),
        "traces": paired("trace", lambda i, o: {**i, **o}),
    }

    def lines(rows):
        return "[\n" + ",\n".join(json.dumps(row, separators=(",", ":")) for row in rows) + "\n]"

    source = {
        "minecraft": "1.21",
        "server_jar_sha256": hashlib.sha256((directory / "server-1.21.jar").read_bytes()).hexdigest(),
        "oracle_inner_sha256": hashlib.sha256((directory / "server-inner-1.21.jar").read_bytes()).hexdigest(),
        "generator": "tools/effect_trace_generate.py",
        "oracle": "tools/effect_trace_oracle.java",
    }
    args.out.write_text('{"source":' + json.dumps(source) + "".join(f',"{name}":{lines(rows)}' for name, rows in tables.items()) + "}\n")
    print({**{name: len(rows) for name, rows in tables.items()}, "bytes": args.out.stat().st_size})


if __name__ == "__main__":
    main()
