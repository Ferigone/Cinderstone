// SPDX-License-Identifier: GPL-2.0-only
// The same effects, attributes, potions and foods on the original 1.21 server
// and on the native one, seen by the player and by a bystander. Compares the
// packets and their order.
//
// The original server is not part of this repository. Running it requires
// accepting the Minecraft EULA (https://aka.ms/MinecraftEULA) with --accept-eula.
import mc from 'minecraft-protocol';
import minecraftData from 'minecraft-data';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdtemp, readFile, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {pause, uuid} from './survival_client.mjs';

const [binary, jar, output, eula] = process.argv.slice(2);
assert.equal(eula, '--accept-eula', 'BINARY SERVER_JAR REPORT --accept-eula');
const md = minecraftData('1.21');
// The library gives potions a name that only later versions have.
(function drop(node) {
  if (!node || typeof node !== 'object') return;
  if (node.potion_contents?.[0] === 'container') node.potion_contents[1] = node.potion_contents[1].filter(f => f.name !== 'customName');
  Object.values(node).forEach(drop);
})(md.protocol.types);
const vectors = JSON.parse(await readFile(new URL('../fixtures/effect-trace-vectors.json', import.meta.url)));
const potion = name => vectors.potions.find(p => p[1] === 'minecraft:' + name)[0];
const effect = name => vectors.effects.find(e => e.key === 'minecraft:' + name).id;

// Not compared: what the bystander picks up from a dead player, the sounds of
// putting on armour and the second line of a syntax error.
const EQUIP_SOUNDS = new Set(md.soundsArray.filter(s => s.name.startsWith('item.armor.equip')).map(s => s.id - 1));
const SKIPPED = line => /"command\.context\.here"/.test(line) || EQUIP_SOUNDS.has(Number(line.match(/^sound \{"soundId":(\d+)/)?.[1]));
// The original walks its effects in the order of an identity hash, which is
// another one in every run. Whether an attribute goes out before or after the
// entity data depends on the tick in which a command arrives. A bystander that
// starts to see the player gets everything, and what is still dirty once more.
const RENEWED = line => line.startsWith('effect ') && line.split(' ')[2] === String(effect('water_breathing'));
// Updates of one effect stay in their order; only different effects may swap.
const effectOf = line => line.split(' ').slice(0, 3).join(' ');
const inOrder = lines => lines.map((line, n) => [effectOf(line), n, line]).sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : a[1] - b[1]).map(entry => entry[2]);
function comparable(lines, paired) {
  const parts = {effects: [], attributes: [], data: [], sounds: [], rest: []};
  for (const line of lines) {
    if (/^(remove_)?effect /.test(line)) {
      const last = parts.effects.at(-1), kind = line.split(' ')[0];
      // How often the turtle helmet renewed its effect depends on the tick count.
      if (RENEWED(line) && last?.kind === kind && last.lines.findLast(l => effectOf(l) === effectOf(line)) === line) continue;
      if (last?.kind === kind) last.lines = inOrder([...last.lines, line]); else parts.effects.push({kind, lines: [line]});
    } else if (paired && (parts.attributes.includes(line) || parts.data.includes(line))) continue;
    else if (line.startsWith('attributes ')) parts.attributes.push(line);
    else if (line.startsWith('metadata ')) parts.data.push(line);
    else if (line.startsWith('sound ')) parts.sounds.push(line);
    else parts.rest.push(line);
  }
  return parts;
}
// The port puts a new player one block above the ground. A client falls; this
// one has no gravity and steps down, or it would be kicked for flying.
const GROUND = 64;
const PAIRED = new Set(['relog', 'respawn']);
const option = particle => JSON.stringify(particle);

function summary(name, d, ids) {
  const who = id => ids[id];
  switch (name) {
    case 'entity_effect': return `effect ${who(d.entityId)} ${d.effectId} level ${d.amplifier} for ${d.duration} flags ${d.flags}`;
    case 'remove_entity_effect': return `remove_effect ${who(d.entityId)} ${d.effectId}`;
    case 'entity_update_attributes': return who(d.entityId) && `attributes ${who(d.entityId)} ` + JSON.stringify(d.properties
      .map(p => [p.key, p.value, p.modifiers.map(m => [m.uuid, m.amount, m.operation]).sort()]).sort((a, b) => a[0] < b[0] ? -1 : 1));
    case 'entity_metadata': return who(d.entityId) && `metadata ${who(d.entityId)} ` + JSON.stringify(d.metadata.map(m => [m.key, m.key === 10 ? [...m.value].sort((a, b) => option(a) < option(b) ? -1 : 1) : m.value]).sort((a, b) => a[0] - b[0]));
    case 'entity_status': return who(d.entityId) && `status ${who(d.entityId)} ${d.entityStatus}`;
    case 'damage_event': return `damage ${who(d.entityId)} type ${d.sourceTypeId}`;
    case 'update_health': return `health ${d.health} ${d.food} ${d.foodSaturation}`;
    case 'set_slot': return `slot ${d.slot} ${d.item?.itemCount ? md.items[d.item.itemId].name + ' ' + d.item.itemCount : 'empty'}`;
    case 'sound_effect': return `sound ${d.soundId ?? JSON.stringify(d.sound)} ${d.soundCategory}`;
    case 'system_chat': return `chat ${JSON.stringify(d.content)}`;
    case 'respawn': case 'death_combat_event': return name;
    default: return null;
  }
}

async function record(label, port, launch) {
  const folder = await mkdtemp(path.join(tmpdir(), `effects-order-${label}-`));
  await writeFile(path.join(folder, 'ops.json'), JSON.stringify([{uuid: uuid('Keeper'), name: 'Keeper', level: 4, bypassesPlayerLimit: false}]));
  await writeFile(path.join(folder, 'eula.txt'), 'eula=true\n');
  await writeFile(path.join(folder, 'server.properties'), Object.entries({
    'server-ip': '127.0.0.1', 'server-port': port, 'online-mode': false, 'enforce-secure-profile': false, 'spawn-protection': 0, 'gamemode': 'creative',
    'view-distance': 2, 'simulation-distance': 2, 'level-type': 'minecraft:flat', 'level-seed': 0, 'generate-structures': false, 'spawn-animals': false,
    'spawn-monsters': false, 'spawn-npcs': false, 'difficulty': 'easy', 'max-tick-time': 60000, 'enable-query': false, 'enable-rcon': false,
    'generator-settings': JSON.stringify({biome: 'minecraft:plains', layers: [{block: 'minecraft:bedrock', height: 1}, {block: 'minecraft:stone', height: 124},
      {block: 'minecraft:dirt', height: 2}, {block: 'minecraft:grass_block', height: 1}]})}).map(([k, v]) => `${k}=${v}\n`).join(''));
  const {command, args, ready, cwd} = launch(folder, port);
  const server = spawn(command, args, {cwd, stdio: ['pipe', 'pipe', 'pipe']});
  let log = ''; server.stdout.on('data', b => log += b); server.stderr.on('data', b => log += b);
  const until = async (test, what, timeout = 20000) => {
    for (const end = Date.now() + timeout; !test(); await pause(10)) {
      if (server.exitCode !== null) throw Error(`${label} exited at ${what}: ${log.slice(-1500)}`);
      if (Date.now() > end) throw Error(`${label} timeout: ${what}: ${log.slice(-1500)}`);
    }
  };
  try {
    await until(() => log.includes(ready), 'startup', 120000);
    const ids = {};
    const join = async name => {
      const p = {trace: []}, client = p.client = mc.createClient({host: '127.0.0.1', port, username: name, auth: 'offline', version: '1.21', hideErrors: true});
      client.on('packet', (d, m) => {
        if (m.name === 'login') { p.id = d.entityId; for (const id in ids) if (ids[id] === name) delete ids[id]; ids[p.id] = name; }
        if (m.name === 'position') { client.write('teleport_confirm', {teleportId: d.teleportId}); client.write('position_look', {x: d.x, y: d.y, z: d.z, yaw: 0, pitch: 0, onGround: d.y === GROUND}); p.at = {...d, y: GROUND}; p.placed = true; }
        if (m.name === 'chunk_batch_finished') client.write('chunk_batch_received', {chunksPerTick: 16});
        if (m.name === 'kick_disconnect') p.kicked = d;
        if (m.state !== 'play') return;
        const line = summary(m.name, d, ids); if (line) p.trace.push(line);
      });
      client.on('error', e => p.error = String(e)); client.on('end', r => { p.ended = String(r); clearInterval(p.timer); });
      p.timer = setInterval(() => { if (p.placed && !p.ended) client.write('position', {x: p.at.x, y: p.at.y, z: p.at.z, onGround: true}); }, 200);
      await until(() => p.placed, 'join ' + name);
      return p;
    };
    let keeper = await join('Keeper'); const watcher = await join('Watcher');
    await pause(1500);
    const say = async (command, ms = 250) => { keeper.client.write('chat_command', {command}); await pause(ms); };
    const give = (slot, name, components = []) => keeper.client.write('set_creative_slot', {slot,
      item: name ? {itemCount: 1, itemId: md.itemsByName[name].id, addedComponentCount: components.length, removedComponentCount: 0, components, removeComponents: []} : {itemCount: 0}});
    const report = {}, stage = async (name, act, settle = 700) => {
      keeper.trace.length = watcher.trace.length = 0; await act(); await pause(settle);
      for (const p of [keeper, watcher]) if (p.ended ?? p.error) throw Error(`${label} ${name}: ${JSON.stringify([ids[p.id], p.ended, p.error, p.kicked])} ${log.slice(-1500)}`);
      report[name] = {player: keeper.trace.filter(l => !SKIPPED(l) && !/^(attributes|metadata) Watcher/.test(l)), bystander: watcher.trace.filter(l => !SKIPPED(l) && !/^slot|Watcher/.test(l))};
    };
    const use = async (slot, ticks = 32) => {
      keeper.client.write('held_item_slot', {slotId: slot}); await pause(150);
      keeper.client.write('use_item', {hand: 0, sequence: 0, rotation: {x: 0, y: 0}}); await pause(ticks * 50 + 250);
    };

    await stage('equipment', async () => { give(36, 'diamond_sword'); await pause(200); give(5, 'turtle_helmet'); await pause(200); give(8, 'netherite_boots'); }, 900);
    await stage('equipment off', async () => { give(5); await pause(200); give(8); }, 900);
    await say('gamerule naturalRegeneration false');
    ['diamond_sword', 'golden_apple', 'potion', 'potion', 'milk_bucket', 'honey_bottle', 'suspicious_stew', 'ominous_bottle', 'potion'].forEach((item, n) => give(36 + n, item, {
      2: [{type: 'potion_contents', data: {potionId: potion('strong_poison'), customEffects: []}}],
      3: [{type: 'potion_contents', data: {potionId: potion('turtle_master'), customColor: 0x336699, customEffects: [{id: effect('strength'), details: {amplifier: 2, duration: 300, ambient: false, showParticles: true, showIcon: true}}]}}],
      6: [{type: 'suspicious_stew_effects', data: {effects: [{effect: effect('saturation'), duration: 7}, {effect: effect('blindness'), duration: 160}]}}],
      7: [{type: 'ominous_bottle_amplifier', data: 2}],
      8: [{type: 'potion_contents', data: {potionId: potion('strong_harming'), customEffects: []}}]}[n]));
    await pause(300);
    await stage('survival', () => say('gamemode survival'));
    for (const [name, commands] of Object.entries({
      'give and stack': ['effect give Keeper speed 30 1', 'effect give Keeper speed 60 0', 'effect give Keeper speed 5 0', 'effect give Keeper speed 2 3 true'],
      'limits': ['effect give Keeper health_boost 60 1', 'effect give Keeper absorption 60 0', 'effect give Keeper instant_health 1 2', 'effect clear Keeper health_boost'],
      'infinite': ['effect give Keeper invisibility infinite', 'effect give Keeper glowing infinite 0 true', 'effect give Keeper glowing 10'],
      'clear': ['effect clear Keeper speed', 'effect clear Keeper speed', 'effect clear', 'effect clear'],
      'attributes': ['attribute Keeper generic.max_health get', 'attribute Keeper generic.max_health base set 26.5', 'attribute Keeper generic.max_health base get 2',
        'attribute Keeper generic.max_health modifier add test:more 4 add_value', 'attribute Keeper generic.max_health modifier add test:more 4 add_value',
        'attribute Keeper generic.max_health modifier value get test:more 10', 'attribute Keeper generic.max_health get', 'attribute Keeper generic.max_health modifier remove test:more',
        'attribute Keeper generic.max_health modifier remove test:more', 'attribute Keeper generic.max_health base set 20', 'attribute Keeper generic.follow_range get',
        'attribute Keeper generic.luck modifier add test:luck 0.5 add_multiplied_total'],
      'errors': ['effect give Keeper nothing', 'effect give Keeper speed 1000001', 'effect give Nobody speed', 'attribute Keeper generic.nothing get'],
    })) await stage(name, async () => { for (const command of commands) await say(command); });
    await stage('damage limits', async () => { await say('effect give Keeper resistance 4 1'); await say('effect give Keeper instant_damage 1 1'); }, 4200);
    await stage('golden apple', () => use(1), 1200);
    await stage('milk', () => use(4));
    await stage('strong poison', () => use(2), 3000);
    await stage('honey', async () => {
      // Drink right after a poison tick, so that both runs count the same ones.
      keeper.client.write('held_item_slot', {slotId: 5}); await pause(150);
      keeper.trace.length = 0; await until(() => keeper.trace.some(l => l.startsWith('damage')), 'poison tick');
      await pause(100); keeper.trace.length = watcher.trace.length = 0; await use(5, 40);
    });
    await stage('turtle master', () => use(3));
    await stage('stew', () => use(6));
    await stage('ominous bottle', () => use(7));
    await stage('relog', async () => {
      keeper.client.end(); await until(() => keeper.ended, 'leave'); await pause(500); keeper = await join('Keeper');
    }, 1000);
    // Only the packets about effects and attributes have a fixed place here.
    for (const side of ['player', 'bystander']) report.relog[side] = report.relog[side].filter(l => /^(effect|attributes)/.test(l));
    await stage('death', async () => { await say('effect clear'); await say('effect give Keeper regeneration 60'); await say('kill'); }, 1500);
    await stage('respawn', async () => { keeper.placed = false; keeper.client.write('client_command', {actionId: 0}); await until(() => keeper.placed, 'respawn'); }, 1200);
    // A player that respawns near its own items picks them up.
    report.respawn.player = report.respawn.player.filter(l => !l.startsWith('slot'));
    return report;
  } finally {
    if (process.env.FLOW_LOGS) await writeFile(path.join(process.env.FLOW_LOGS, `effects-${label}.log`), log).catch(error => console.error(String(error)));
    server.kill('SIGTERM'); await until(() => false, 'stop', 15000).catch(() => {}); if (server.exitCode === null) server.kill('SIGKILL');
  }
}

const java = (folder, port) => ({command: 'java', args: ['-Xms128M', '-Xmx1024M', '-jar', path.resolve(jar), 'nogui'], ready: 'Done (', cwd: folder});
const native = (folder, port) => ({command: path.resolve(binary), ready: '"event":"listening"', cwd: process.cwd(), args: ['--allow-offline', '--bind', '127.0.0.1', '--port', String(port),
  '--world', path.join(folder, 'world.json'), '--server-directory', folder, '--view-distance', '2']});
// Both servers stop before a failure of either one ends this script.
const runs = await Promise.allSettled([record('original', 25753, java), record('native', 25754, native)]);
for (const run of runs) if (run.status === 'rejected') throw run.reason;
const [original, port] = runs.map(run => run.value);
const equal = Object.fromEntries(Object.keys(original).flatMap(stage => ['player', 'bystander'].map(side =>
  [`${stage}.${side}`, JSON.stringify(comparable(original[stage][side], PAIRED.has(stage))) === JSON.stringify(comparable(port[stage][side], PAIRED.has(stage)))])));
await writeFile(path.resolve(output), JSON.stringify({equal, original, native: port}, null, 1));
console.log(JSON.stringify(equal));
process.exit(Object.values(equal).every(Boolean) ? 0 : 1);
