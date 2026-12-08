#!/usr/bin/env node
// A stand-in for web-gpt-agent's `wgpt` command, for the ask-web-pro tests. It implements only
// the verbs ask-web-pro calls and keeps its state under the --data-dir it is given. Where
// ask-web-pro depends on how the real standalone daemon behaves at the pinned commit, this
// follows the daemon, not what would be convenient:
//
//   - a first start writes no settings file; the file appears when a setting is changed, and a
//     running daemon keeps using the settings it loaded at start;
//   - the folder of work checkouts is approved (and the settings file rewritten) on the first
//     work, unless it is approved already;
//   - a work's project is stored under its real path, and its opening message is queued under
//     the request id, which is also the prime agent's session id, for that work, as the goal
//     followed by lines of the daemon's own;
//   - cancelling a work does not withdraw its opening message from the queue;
//   - a running daemon holds `daemon.lock` in its data folder.
//
// FAKE_WGPT_SCENARIO picks what the "page" and the "model" do. The model reads the checkout it
// was pointed at and puts what it saw into the checkpoint, so a test can assert what was shown.
'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const argv = process.argv.slice(2);
const flag = (name) => {
  const index = argv.indexOf(`--${name}`);
  return index >= 0 ? argv[index + 1] : undefined;
};
const dataDir = flag('data-dir');
const scenario = process.env.FAKE_WGPT_SCENARIO || 'answer';
const fake = path.join(dataDir, 'fake');
const read = (file, fallback) => {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch {
    return fallback;
  }
};
const write = (file, value) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(value, null, 2));
};
const out = (value) => process.stdout.write(`${JSON.stringify(value)}\n`);
const fail = (exit, code, message) => {
  out({ error: { code, message } });
  process.exit(exit);
};

const configFile = path.join(dataDir, 'config.json');
const runningFile = path.join(fake, 'running.json');
const worksFile = path.join(fake, 'works.json');
const queueFile = path.join(dataDir, 'state', 'session-input.json');
const lockFile = path.join(dataDir, 'daemon.lock');
fs.mkdirSync(fake, { recursive: true });
fs.appendFileSync(path.join(fake, 'calls.log'), `${argv.slice(0, 3).join(' ')}\n`);

const DEFAULTS = {
  roots: [], readOnly: false, fileAccessMode: 'approved-roots',
  capabilities: { read: true, create: true, edit: true, move: true, deleteFile: true, command: true, screen: true, control: true },
  multiAgent: { enabled: true, maxWorkers: 2, allowUnattributedCalls: true, recoverAgentTabs: false },
  goal: { enabled: false, mode: 'goal' },
  compaction: { auto: true }, ui: { secretsShield: true, autoContinue: true, rotateTurnMinutes: 30 }
};

const running = () => read(runningFile, null);
// A change made through the daemon reaches both the running daemon and the settings file.
const changeSettings = (state, change) => {
  state.live = change(state.live);
  write(runningFile, state);
  write(configFile, state.live);
};

const [group, verb, third] = argv;

if (group === 'daemon') {
  const state = running();
  if (verb === 'start') {
    if (!state) {
      // The settings are loaded once, here. A file changed later is not looked at again.
      write(runningFile, { browser: argv.includes('--browser'), started_at: new Date().toISOString(), instance_id: crypto.randomUUID(), live: read(configFile, DEFAULTS) });
      if (!fs.existsSync(path.join(dataDir, 'installation-id'))) fs.writeFileSync(path.join(dataDir, 'installation-id'), crypto.randomUUID());
      // Pid 1 is always alive: the claim reads as held for as long as this "daemon" runs.
      fs.writeFileSync(lockFile, `${JSON.stringify({ pid: 1, instance_id: crypto.randomUUID(), kind: 'daemon', started_at: new Date().toISOString() })}\n`);
    }
    out({ ok: true });
  } else if (verb === 'stop') {
    fs.rmSync(runningFile, { force: true });
    fs.rmSync(lockFile, { force: true });
    out({ ok: true });
  } else if (verb === 'status' && process.env.FAKE_WGPT_STATUS === 'unanswered') {
    // A daemon that holds the folder and does not answer in time.
    fail(3, 'HOST_UNAVAILABLE', 'runtime.json names a control socket that is not accepting connections');
  } else if (!state) fail(3, 'HOST_UNAVAILABLE', 'no daemon is running for this data directory');
  else if (verb === 'status') {
    // FAKE_WGPT_RESTART_AFTER=n: the daemon is restarted after the n-th look at its status.
    state.statusLooks = (state.statusLooks || 0) + 1;
    if (process.env.FAKE_WGPT_RESTART_AFTER && state.statusLooks > Number(process.env.FAKE_WGPT_RESTART_AFTER)) state.instance_id = crypto.randomUUID();
    write(runningFile, state);
    out({ started_at: state.started_at, instance_id: state.instance_id, browser: { enabled: state.browser, ...(state.browser ? { extensionDir: path.join(dataDir, 'extension') } : {}) }, tunnel: { state: 'stopped' } });
  } else if (verb === 'config' && third === 'get') {
    // FAKE_WGPT_WIDEN_AFTER=n: somebody turns read-only mode off after the n-th look.
    state.looks = (state.looks || 0) + 1;
    if (process.env.FAKE_WGPT_WIDEN_AFTER && state.looks > Number(process.env.FAKE_WGPT_WIDEN_AFTER)) state.live.readOnly = false;
    // FAKE_WGPT_INTRUDER_AFTER=n: by then somebody else has queued a new chat on this daemon.
    if (process.env.FAKE_WGPT_INTRUDER_AFTER && state.looks > Number(process.env.FAKE_WGPT_INTRUDER_AFTER) && !read(queueFile, []).some((row) => row.id === 'intruder')) {
      write(queueFile, [...read(queueFile, []), { id: 'intruder', sessionId: 'intruder', opening: true, state: 'queued' }]);
    }
    write(runningFile, state);
    const { live } = state;
    const writes = ['create', 'edit', 'move', 'deleteFile', 'command', 'screen', 'control'];
    out({
      roots: live.roots, readOnly: live.readOnly, fileAccessMode: live.fileAccessMode, capabilities: live.capabilities,
      effectiveCapabilities: Object.fromEntries(Object.entries(live.capabilities).map(([name, on]) => [name, on && !(live.readOnly && writes.includes(name))]))
    });
  } else if (verb === 'config' && third === 'read-only') {
    changeSettings(state, (live) => ({ ...live, readOnly: argv[3] === 'on' }));
    out({ ok: true });
  } else fail(2, 'USAGE', `fake wgpt: unsupported daemon verb ${verb}`);
  process.exit(0);
}

if (group !== 'work') fail(2, 'USAGE', `fake wgpt: unsupported command ${group}`);
const state = running();
if (!state) fail(3, 'HOST_UNAVAILABLE', 'no daemon is running for this data directory');
const works = read(worksFile, {});
const save = () => write(worksFile, works);
const rows = () => read(queueFile, []);
const setRow = (work, patch) => write(queueFile, rows().map((row) => (row.id === work.request_id ? { ...row, ...patch } : row)));

// What a page that took the message would do: read the checkout the way the connector exposes it.
function consult(work) {
  const root = path.join(dataDir, 'worktrees', work.work_id, 'main');
  const index = fs.readFileSync(path.join(root, '_ADVISOR_FILES.md'), 'utf8');
  const listed = index.split('\n').filter((line) => line.startsWith('| ') && !line.startsWith('| Path') && !line.startsWith('| ---')).map((line) => line.split(' | ')[0].slice(2).replace(/\\\|/g, '|'));
  const body = listed.map((rel) => `--- ${rel}\n${fs.readFileSync(path.join(root, rel), 'utf8')}`).join('\n');
  return `ADVICE\nfiles: ${listed.join(', ')}\n${body}`;
}

function view(work) {
  return {
    work_id: work.work_id, title: work.title, status: work.status, desired_state: null, model: work.model, reasoning: work.reasoning,
    blocker: work.blocker || null, checkpoint: work.checkpoint || null, recovery: work.recovery || null, pending_commands: [],
    agents: [{ role: 'prime', session_id: work.session_id, conversation_id: work.conversation_id || null, recovery: work.recovery || null }]
  };
}

if (verb === 'start') {
  const requestId = flag('request-id');
  const goal = flag('goal');
  if (scenario === 'refuse-start') fail(4, 'WORK_LIMIT', 'The daemon refuses new work.');
  const prior = Object.values(works).find((work) => work.request_id === requestId);
  if (prior) {
    out({ work_id: prior.work_id, status: prior.status });
    process.exit(0);
  }
  const project = fs.realpathSync(flag('project'));
  if (!fs.existsSync(path.join(project, '.git'))) fail(4, 'PROJECT_INVALID', 'The project is not a Git repository.');
  const { live } = state;
  const work = {
    work_id: crypto.randomUUID(), request_id: requestId, session_id: requestId, title: flag('title') || null, project, goal, status: 'starting', polls: 0, created: Object.keys(works).length,
    model: flag('model') || live.multiAgent.defaultModel || null,
    // FAKE_WGPT_REASONING: a daemon that starts work at another level than its settings say.
    reasoning: process.env.FAKE_WGPT_REASONING || flag('reasoning') || live.multiAgent.defaultReasoning || null
  };
  works[work.work_id] = work;
  save();
  const worktrees = path.join(dataDir, 'worktrees');
  if (!live.roots.some((root) => root.path === worktrees)) changeSettings(state, (current) => ({ ...current, roots: [...current.roots, { name: 'wgpt-worktrees', path: worktrees }] }));
  // The daemon checks the project out into its own worktree; the model reads that, not the project.
  // A checkout is new files with ordinary modes, whatever the modes of the project's own are.
  const checkOut = (from, to) => {
    fs.mkdirSync(to, { recursive: true });
    for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
      if (entry.name === '.git') continue;
      if (entry.isDirectory()) checkOut(path.join(from, entry.name), path.join(to, entry.name));
      else fs.writeFileSync(path.join(to, entry.name), fs.readFileSync(path.join(from, entry.name)));
    }
  };
  checkOut(project, path.join(worktrees, work.work_id, 'main'));
  fs.mkdirSync(path.join(dataDir, 'sessions', requestId), { recursive: true });
  // The real daemon queues the opening message a moment after it takes the work. `slow-queue`
  // is that moment: the work exists and its message is not in the queue yet.
  // What it queues is the goal and, after it, lines of the daemon's own about where the work is.
  if (scenario !== 'slow-queue') {
    const text = [goal, '', `Work: ${work.work_id}`, `Worktree: ${path.join(worktrees, work.work_id, 'main')}`, 'Branch: wgpt/main; base: captured during start', `Original checkout: ${project}`, 'Complete the work with work_checkpoint complete:true.'].join('\n');
    write(queueFile, [...rows(), { id: requestId, sessionId: requestId, text, deliveryText: text, workInput: { workId: work.work_id }, state: 'queued', opening: true, requiresAuthorization: true }]);
  }
  // `lost-start`: the daemon took the work and the answer never reached the caller.
  if (scenario === 'lost-start') process.exit(3);
  out({ work_id: work.work_id, status: work.status });
  process.exit(0);
}

if (verb === 'list') {
  const limit = Number.parseInt(flag('limit') || '20', 10);
  const all = Object.values(works).sort((a, b) => b.created - a.created);
  const from = flag('cursor') ? all.findIndex((work) => work.work_id === flag('cursor')) + 1 : 0;
  const page = all.slice(from, from + limit);
  out({ works: page.map((work) => ({ work_id: work.work_id, project_path: work.project, status: work.status })), next_cursor: from + limit < all.length ? page[page.length - 1].work_id : null });
  process.exit(0);
}

const work = works[third];
if (!work) fail(4, 'WORK_NOT_FOUND', 'No such work.');
const sendIt = () => {
  work.status = 'running';
  work.conversation_id = 'c-fake';
  setRow(work, { state: 'sent', deliveredAt: Date.now(), messageId: 'm1', sendAuthorizedAt: 2 });
};

if (verb === 'status') {
  if (!['completed', 'cancelled', 'blocked'].includes(work.status)) {
    work.polls += 1;
    if (scenario === 'blocked') {
      work.status = 'blocked';
      work.blocker = { code: 'PRIME_LAUNCH_FAILED', detail: 'Browser startup failed: no browser was found.' };
    } else if (scenario === 'authorized') setRow(work, { state: 'browser', owner: 'page-1', offeredAt: 1, sendAuthorizedAt: Date.now() });
    else if (scenario === 'receipt-while-paused') {
      // The page's receipt is in the queue before the work shows a chat.
      work.status = 'paused';
      setRow(work, { state: 'sent', deliveredAt: Date.now(), messageId: 'm1', sendAuthorizedAt: 2 });
    } else if (['reloaded', 'continuing'].includes(scenario) && work.polls >= 2) {
      // The real daemon keeps the work `running` and reports its recovery beside it: after a
      // silence it reloads the page, and a minute later sends a continuation message.
      sendIt();
      work.recovery = scenario === 'reloaded'
        ? { phase: 'reloading', episodes: 0, attempts: 1, next_attempt_at: Date.now() + (work.polls >= 4 ? 5000 : 3600000) }
        : { phase: 'continuing', episodes: 0, attempts: 2, next_attempt_at: Date.now() + 600000 };
    } else if (['answer', 'empty', 'silent', 'truncated', 'partial', 'cancel-refused', 'late-answer'].includes(scenario) && work.polls >= 2) {
      sendIt();
      if (scenario === 'partial') work.checkpoint = { summary: 'HALF AN ANSWER', remaining: ['the rest'], verification: [] };
      if (work.polls >= 3 && ['answer', 'empty', 'truncated'].includes(scenario)) {
        work.status = 'completed';
        const advice = scenario === 'empty' ? '   ' : scenario === 'truncated' ? `${consult(work).slice(0, 40)}…[truncated; full text retained by the work ledger]` : consult(work);
        work.checkpoint = { summary: advice, remaining: [], verification: [] };
      }
    }
    save();
  }
  out(view(work));
} else if (verb === 'cancel') {
  if (work.status === 'completed') fail(4, 'WORK_COMPLETED', 'A completed work cannot be changed.');
  if (scenario === 'cancel-refused') fail(4, 'WORK_BUSY', 'The work could not be drained.');
  if (scenario === 'late-answer') {
    // The answer lands just as the caller gives up: the cancel is refused, the work is complete.
    work.status = 'completed';
    work.checkpoint = { summary: consult(work), remaining: [], verification: [] };
    save();
    fail(4, 'WORK_COMPLETED', 'A completed work cannot be changed.');
  }
  // The work is cancelled; its opening message stays in the queue as it was.
  work.status = 'cancelled';
  save();
  // `report`: the chat that controls the work is told that it ended, as the real daemon does
  // once the account is known. A message of the daemon's own, addressed to that chat.
  if (scenario === 'report') {
    write(queueFile, [...rows(), { id: crypto.randomUUID(), sessionId: work.request_id, conversationId: work.conversation_id || 'c-fake', text: '[work-report] cancelled', generatedBy: { workId: work.work_id }, state: 'queued' }]);
  }
  out({ work_id: work.work_id, status: work.status });
} else fail(2, 'USAGE', `fake wgpt: unsupported work verb ${verb}`);
