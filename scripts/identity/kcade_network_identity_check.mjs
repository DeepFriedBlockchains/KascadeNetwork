// Provisional KASCADE-native network identity (`kcade-<net>`) isolation check.
//
// Isolated and disposable: every node uses a fresh temporary appdir on
// 127.0.0.1, with no DNS seeds and no UPnP. Nothing existing is opened or migrated.
//
// Usage: node scripts/identity/kcade_network_identity_check.mjs <kcade-kaspad> <zkas-kaspad> [out-dir]
//   <kcade-kaspad>: built with --features kascade-network-identity,kaspa-addresses/kascade-address-identity
//   <zkas-kaspad>:  any build with the inherited zkas-<net> network identity
// Needs Node >= 22 (global WebSocket). Exits 1 if any case fails.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const [KCADE, ZKAS, OUT = fs.mkdtempSync(path.join(os.tmpdir(), 'kcade-netid-'))] = process.argv.slice(2);
if (!KCADE || !ZKAS) { console.error('usage: <kcade-kaspad> <zkas-kaspad> [out-dir]'); process.exit(2); }
fs.mkdirSync(OUT, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const rec = (c, ok, detail) => { results.push({ case: c, pass: !!ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'} ${c} | ${typeof detail === 'string' ? detail : JSON.stringify(detail)}`); };

let nextPort = 23100;
const nodes = [];
function start(bin, name, { connect = [], appdir, mining = false } = {}) {
  appdir ??= fs.mkdtempSync(path.join(os.tmpdir(), `netid-${name}-`));
  const p2p = nextPort++, grpc = nextPort++, json = nextPort++;
  const args = ['--simnet', '--nodnsseed', '--disable-upnp', `--appdir=${appdir}`, `--listen=127.0.0.1:${p2p}`,
    `--rpclisten=127.0.0.1:${grpc}`, `--rpclisten-json=127.0.0.1:${json}`, '--utxoindex', ...connect.map((c) => `--connect=127.0.0.1:${c.p2p}`)];
  if (mining) args.push('--enable-unsynced-mining');
  const log = path.join(OUT, `${name}.log`);
  const proc = spawn(bin, args, { stdio: ['ignore', fs.openSync(log, 'a'), fs.openSync(log, 'a')] });
  const n = { name, bin, appdir, p2p, grpc, json, log, proc, exited: null };
  proc.on('exit', (code) => { n.exited = code; });
  nodes.push(n);
  return n;
}
async function stop(n) { if (n.exited === null) { n.proc.kill('SIGINT'); for (let i = 0; i < 300 && n.exited === null; i++) await sleep(100); } }
async function rpc(n, method, params = {}) {
  for (let attempt = 0; attempt < 60; attempt++) {
    try {
      return await new Promise((resolve, reject) => {
        const ws = new WebSocket(`ws://127.0.0.1:${n.json}`);
        const t = setTimeout(() => { ws.close(); reject(new Error('timeout')); }, 5000);
        ws.onopen = () => ws.send(JSON.stringify({ id: 1, method, params }));
        ws.onmessage = (e) => { clearTimeout(t); ws.close(); resolve(JSON.parse(e.data)); };
        ws.onerror = () => { clearTimeout(t); reject(new Error('ws error')); };
      });
    } catch (e) { if (n.exited !== null) throw new Error(`${n.name} exited ${n.exited}`); await sleep(500); }
  }
  throw new Error(`${n.name}: no rpc`);
}
const dag = async (n) => (await rpc(n, 'getBlockDagInfo')).params;
const peers = async (n) => ((await rpc(n, 'getConnectedPeerInfo')).params.peerInfo || []).length;
async function mine(n, count, payAddress) {
  for (let i = 0; i < count; i++) {
    const t = await rpc(n, 'getBlockTemplate', { payAddress, extraData: [] });
    if (t.error) throw new Error(JSON.stringify(t.error));
    const s = await rpc(n, 'submitBlock', { block: t.params.block, allowNonDAABlocks: false });
    if (s.error) throw new Error(JSON.stringify(s.error));
    await sleep(150);
  }
}
const logHas = (n, re) => re.test(fs.readFileSync(n.log, 'utf8'));
async function waitFor(fn, ms = 30000) { const end = Date.now() + ms; while (Date.now() < end) { try { if (await fn()) return true; } catch {} await sleep(500); } return false; }
const KPAY = 'kcadesim:qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqged27cfe';

try {
  // 1. Three KASCADE-identity nodes form a network and converge.
  const k1 = start(KCADE, 'k1', { mining: true });
  await rpc(k1, 'getServerInfo');
  const k2 = start(KCADE, 'k2', { connect: [k1] });
  const k3 = start(KCADE, 'k3', { connect: [k1, k2] });
  rec('three kcade-simnet nodes connect', await waitFor(async () => (await peers(k1)) >= 2 && (await peers(k3)) >= 1), { k1: await peers(k1), k2: await peers(k2), k3: await peers(k3) });
  await mine(k1, 20, KPAY);
  const conv = await waitFor(async () => { const [a, b, c] = await Promise.all([dag(k1), dag(k2), dag(k3)]); return a.sink === b.sink && b.sink === c.sink && a.virtualDaaScore === c.virtualDaaScore && a.blockCount >= 20; });
  const [d1, d2, d3] = await Promise.all([dag(k1), dag(k2), dag(k3)]);
  rec('kcade nodes converge on sink and DAA after 20 mined blocks', conv, { sink: [d1.sink, d2.sink, d3.sink].map((s) => s.slice(0, 12)), daa: [d1.virtualDaaScore, d2.virtualDaaScore, d3.virtualDaaScore] });
  rec('kcade datadir is <appdir>/kcade-simnet with identity marker, no zkas-simnet dir',
    fs.readFileSync(path.join(k1.appdir, 'kcade-simnet', 'NETWORK_IDENTITY'), 'utf8').trim() === 'kcade-simnet' && !fs.existsSync(path.join(k1.appdir, 'zkas-simnet')), fs.readdirSync(k1.appdir));

  // 2. Inherited ZKAS node dialling a KASCADE node is refused, and the reverse.
  const z = start(ZKAS, 'z', { connect: [k1], mining: true });
  await rpc(z, 'getServerInfo');
  await sleep(8000);
  rec('zkas-simnet node dialling kcade node: no connection', (await peers(z)) === 0, { zPeers: await peers(z) });
  rec('kcade node logs the network mismatch for the zkas peer', logHas(k1, /kcade-simnet.*zkas-simnet|zkas-simnet.*kcade-simnet/) || logHas(z, /kcade-simnet.*zkas-simnet|zkas-simnet.*kcade-simnet/),
    'Network mismatch logged');
  const k4 = start(KCADE, 'k4', { connect: [z] });
  await rpc(k4, 'getServerInfo');
  await sleep(8000);
  rec('kcade node dialling zkas node: no connection', (await peers(k4)) === 0, { k4Peers: await peers(k4) });
  // The zkas-network peer may be built with either address identity; pay to
  // whichever its codec accepts. That the network name and the address prefix
  // are independent is itself checked here when <zkas-kaspad> carries the
  // kcade address feature.
  let zpay = 'zkassim:qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqrdtwestq';
  if ((await rpc(z, 'getBlockTemplate', { payAddress: zpay, extraData: [] })).error) zpay = KPAY;
  await mine(z, 3, zpay);
  rec('zkas-network node mines (address prefix ' + zpay.split(':')[0] + ' is independent of network name)', (await dag(z)).blockCount === 3, { zBlocks: (await dag(z)).blockCount });
  const dz = await dag(z), dk = await dag(k1);
  rec('chains stay separate (zkas blocks never reach kcade nodes)', dz.sink !== dk.sink && (await dag(k4)).blockCount === 0 && dk.blockCount === 20, { zSink: dz.sink.slice(0, 12), kSink: dk.sink.slice(0, 12), k4Blocks: (await dag(k4)).blockCount });
  await stop(k4);

  // 3. Restart a KASCADE node: it reopens its own datadir and resyncs.
  const before = await dag(k2);
  await stop(k2);
  await mine(k1, 5, KPAY);
  const k2b = start(KCADE, 'k2-restart', { connect: [k1], appdir: k2.appdir });
  const resync = await waitFor(async () => { const [a, b] = await Promise.all([dag(k1), dag(k2b)]); return a.sink === b.sink && a.virtualDaaScore === b.virtualDaaScore; });
  rec('restarted kcade node keeps its data and resyncs to the tip', resync && (await dag(k2b)).blockCount > before.blockCount, { before: before.blockCount, after: (await dag(k2b)).blockCount });

  // 4. Inherited chain data copied into a kcade datadir is refused (fail closed).
  await stop(z);
  const reuse = fs.mkdtempSync(path.join(os.tmpdir(), 'netid-reuse-'));
  fs.cpSync(path.join(z.appdir, 'zkas-simnet', 'datadir'), path.join(reuse, 'kcade-simnet', 'datadir'), { recursive: true });
  const r = spawnSync(KCADE, ['--simnet', '--nodnsseed', '--disable-upnp', `--appdir=${reuse}`, '--listen=127.0.0.1:23999', '--rpclisten=127.0.0.1:23998'], { encoding: 'utf8', timeout: 60000 });
  rec('copied zkas datadir in a kcade profile: node refuses to start, nothing migrated',
    r.status === 1 && /not initialised under the 'kcade-simnet'/.test(r.stdout + r.stderr) && !fs.existsSync(path.join(reuse, 'kcade-simnet', 'NETWORK_IDENTITY')), (r.stdout + r.stderr).trim().split('\n').slice(-1)[0]);
  // 5. A kcade node started next to an inherited datadir ignores it.
  const both = fs.mkdtempSync(path.join(os.tmpdir(), 'netid-both-'));
  fs.cpSync(path.join(z.appdir, 'zkas-simnet'), path.join(both, 'zkas-simnet'), { recursive: true });
  const kb = start(KCADE, 'k-beside-zkas', { appdir: both });
  const db = await dag(kb);
  rec('inherited zkas-simnet dir beside a kcade profile is left untouched and unused', db.blockCount === 0 && logHas(kb, /NOT used or migrated/), { blocks: db.blockCount });
  await stop(kb);
} catch (e) {
  rec('harness error', false, String(e && e.stack || e));
} finally {
  for (const n of nodes) await stop(n);
  fs.writeFileSync(path.join(OUT, 'results.json'), JSON.stringify(results, null, 1));
  const pass = results.filter((r) => r.pass).length;
  console.log(`SUMMARY ${pass} / ${results.length} out ${OUT}`);
  process.exit(pass === results.length ? 0 : 1);
}
