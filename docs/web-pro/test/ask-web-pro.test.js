// Tests for ask-web-pro. Run with: node --test docs/web-pro/test/ask-web-pro.test.js
// Nothing here reaches a browser, ChatGPT or a real web-gpt-agent: `wgpt` is test/fake-wgpt.js.
'use strict';

const assert = require('node:assert/strict');
const { execFile } = require('node:child_process');
const fs = require('node:fs');
const Module = require('node:module');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');

const SCRIPT = path.join(__dirname, '..', 'ask-web-pro');
const FAKE = path.join(__dirname, 'fake-wgpt.js');
// Loaded as a module for its pure parts; the file has no extension, so by path.
const loaded = new Module(SCRIPT, module);
loaded.filename = SCRIPT;
loaded.paths = module.paths;
loaded._compile(fs.readFileSync(SCRIPT, 'utf8').replace(/^#!.*\n/, '\n'), SCRIPT);
const { maskText, planScope, queueState } = loaded.exports;
const HIDDEN = '[redacted]';

// A copy is made read-only. Makes a folder and all in it writable again: for clearing up, and
// for the tests in which somebody changes a copy on purpose.
function loosen(dir) {
  if (!fs.existsSync(dir)) return;
  fs.chmodSync(dir, 0o700);
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) loosen(path.join(dir, entry.name));
    else if (entry.isFile()) fs.chmodSync(path.join(dir, entry.name), 0o600);
  }
}

function sandbox(t) {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ask-web-pro-')));
  t.after(() => {
    loosen(path.join(root, 'state'));
    fs.rmSync(root, { recursive: true, force: true });
  });
  const project = path.join(root, 'project');
  const data = path.join(root, 'data');
  const state = path.join(root, 'state');
  const put = (rel, text) => {
    const file = path.join(project, rel);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
  };
  fs.mkdirSync(project);
  const env = { PATH: process.env.PATH, HOME: root, WEB_PRO_WGPT: FAKE, WEB_PRO_DATA_DIR: data, WEB_PRO_STATE_DIR: state, WEB_PRO_POLL_MS: '50' };
  const once = (args, extra = {}) => new Promise((resolve) => {
    execFile(process.execPath, [SCRIPT, ...args], { env: { ...env, ...extra } }, (error, stdout, stderr) => {
      let json = null;
      try {
        json = JSON.parse(stdout);
      } catch { /* not a --json call */ }
      resolve({ code: error ? error.code : 0, stdout, stderr, json });
    });
  });
  const waiting = () => fs.readdirSync(path.join(state, 'asks')).map((id) => JSON.parse(fs.readFileSync(path.join(state, 'asks', id, 'ask.json'), 'utf8')))
    .filter((entry) => entry.state === 'awaiting_approval');
  // What a flow test wants from `ask`: the copy is shown (exit 5), a lead approves the digest
  // that was shown, and the same call again sends it. `once` is one call and nothing more.
  const starts = () => (fs.existsSync(path.join(data, 'fake', 'calls.log')) ? fs.readFileSync(path.join(data, 'fake', 'calls.log'), 'utf8').split('\n').filter((line) => line.startsWith('work start')).length : 0);
  const recorded = (id) => {
    const file = path.join(state, 'asks', id, 'ask.json');
    return fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : null;
  };
  const run = async (args, extra = {}) => {
    if (args[0] !== 'ask') return once(args, extra);
    // The request has an id from the start, and it is that request which is approved. An id
    // may be written `--request-id ID` or `--request-id=ID`; one that is missing or is not an
    // id is the script's to refuse, in the one call.
    // What follows a `--` is patterns, whatever it looks like.
    const end = args.indexOf('--') < 0 ? args.length : args.indexOf('--');
    const given = args.slice(0, end).findIndex((arg) => arg === '--request-id' || arg.startsWith('--request-id='));
    const written = given < 0 ? null : args[given].includes('=') ? args[given].slice(args[given].indexOf('=') + 1) : args[given + 1];
    if (given >= 0 && !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(String(written))) return once(args, extra);
    const id = given >= 0 ? written.toLowerCase() : crypto.randomUUID();
    const call = given >= 0 ? args : [...args.slice(0, end), '--request-id', id, ...args.slice(end)];
    const before = starts();
    const approvedBefore = Boolean((recorded(id) || {}).approval);
    const shown = await once(call, extra);
    // Whatever the first call answers, it hands nothing over unless that id was approved before.
    if (!approvedBefore) assert.equal(starts(), before, 'a call without an approval hands nothing to the daemon');
    if (shown.code !== 5) return shown;
    const copy = recorded(id);
    assert.deepEqual([copy.state, copy.approval, copy.start, copy.sent], ['awaiting_approval', null, 'never', false]);
    const approved = await once(['approve', id, '--digest', copy.digest, '--by', 'test-lead']);
    assert.equal(approved.code, 0, approved.stderr);
    return once(call, extra);
  };
  const wgpt = (args, extra = {}) => new Promise((resolve) => {
    execFile(process.execPath, [FAKE, ...args, '--data-dir', data], { env: { ...process.env, ...extra } }, (error, stdout) => resolve(stdout));
  });
  const calls = (prefix) => fs.readFileSync(path.join(data, 'fake', 'calls.log'), 'utf8').split('\n').filter((line) => line.startsWith(prefix)).length;
  const works = () => Object.values(JSON.parse(fs.readFileSync(path.join(data, 'fake', 'works.json'), 'utf8')));
  const queue = () => JSON.parse(fs.readFileSync(path.join(data, 'state', 'session-input.json'), 'utf8'));
  const setQueue = (rows) => fs.writeFileSync(path.join(data, 'state', 'session-input.json'), JSON.stringify(rows));
  const record = (id) => JSON.parse(fs.readFileSync(path.join(state, 'asks', id, 'ask.json'), 'utf8'));
  const setRecord = (id, change) => fs.writeFileSync(path.join(state, 'asks', id, 'ask.json'), JSON.stringify(change(record(id))));
  // A daemon that has been through `setup` and is running with a browser transport.
  const ready = async () => {
    const setup = await run(['setup']);
    assert.equal(setup.code, 0, setup.stderr);
    await wgpt(['daemon', 'start', '--browser']);
  };
  const restartThroughPrune = async () => {
    await wgpt(['daemon', 'stop']);
    const pruned = await run(['prune']);
    assert.equal(pruned.code, 0, pruned.stderr);
    await wgpt(['daemon', 'start', '--browser']);
    return pruned;
  };
  // The small project most flows ask about.
  const seed = () => {
    put('src/app.py', 'db_password = "hunter2hunter2"\nprint("hello")\n');
    put('src/.env', 'REAL_SECRET=topsecretvalue\n');
    put('docs/notes.md', 'never named\n');
  };
  const ask = (extra = {}, more = []) => run(['ask', 'src', '--project', project, '--question', 'Q', '--json', ...more], extra);
  // Another user of the same daemon starts a work of their own, under a request id of their
  // choosing: the daemon queues its opening message under that id, for that work.
  const stranger = async (requestId, goal = 'Somebody else asks this.') => {
    const other = path.join(root, `stranger-${crypto.randomUUID()}`);
    fs.mkdirSync(path.join(other, '.git'), { recursive: true });
    fs.writeFileSync(path.join(other, 'theirs.txt'), 'not for this consultation\n');
    await wgpt(['work', 'start', '--project', other, '--goal', goal, '--title', 'theirs', '--max-workers', '1', '--request-id', requestId], { FAKE_WGPT_SCENARIO: 'none' });
    return queue().find((row) => row.id === requestId && row.text.startsWith(`${goal}\n`));
  };
  // A file of code that is loaded into the script itself (not into `wgpt`) before it runs.
  const preload = (name, code) => {
    const file = path.join(root, name);
    fs.writeFileSync(file, `'use strict';\nif (process.argv[1] === ${JSON.stringify(SCRIPT)}) {\n${code}\n}\n`);
    return { NODE_OPTIONS: `--require=${file}` };
  };
  // Somebody changes a copy on purpose: it is read-only, so its modes are changed first.
  const copyOf = (id) => {
    loosen(path.join(state, 'asks', id, 'copy'));
    return path.join(state, 'asks', id, 'copy');
  };
  return { root, project, data, state, put, env, run, once, waiting, wgpt, calls, works, queue, setQueue, record, setRecord, ready, restartThroughPrune, seed, ask, stranger, preload, copyOf };
}

const scope = (project, include, more = {}) => planScope({ projectPath: project, include, exclude: [], secrets: 'mask', maxFiles: 300, maxBytes: 8 << 20, denyNames: [], ...more });
const shown = (plan) => plan.files.map((file) => file.rel);
const reason = (plan, rel) => (plan.skipped.find((entry) => entry.rel === rel) || {}).reason;
const outcome = (json) => [json.state, json.sent, json.message_waiting, json.failure ? json.failure.code : null];

// ---- hiding values ----------------------------------------------------------------------------

test('values are hidden by the name they are assigned to, in code', () => {
  const source = [
    'db_password = "hunter2hunter2"',
    "const apiKey = 'abcd1234abcd1234';",
    'token: str = "s3cr3t-value-here"',
    'client.connect(password="p@ss\\"word1")',
    'const secret = `tmpl-literal-9`;',
    'pw = os.getenv("DB_PASSWORD", "fallback-pass-1")',
    'conn = "Server=db;User=app;Password=connstr-pass-2;"',
    'tokenizer = "bert-base-uncased"',
    'max_tokens = "4096"',
    'password_policy = "at least 12 characters"',
    'secret = os.environ["APP_SECRET"]',
    'password = "${DB_PASSWORD}"',
    'client.connect(user=user, password=password)'
  ].join('\n');
  const { text, masked } = maskText(source, 'src/app.py');
  assert.equal(masked, 7);
  for (const leaked of ['hunter2', 'abcd1234', 's3cr3t', 'p@ss', 'word1', 'tmpl-literal', 'fallback-pass', 'connstr-pass']) assert.ok(!text.includes(leaked), leaked);
  for (const kept of ['bert-base-uncased', '"4096"', 'at least 12 characters', 'os.environ["APP_SECRET"]', '${DB_PASSWORD}', 'password=password)']) assert.ok(text.includes(kept), kept);
});

test('values are hidden by their shape, whatever they are assigned to', () => {
  const source = [
    'x = "sk-abcdefghijklmnopqrstuvwxyz012345"',
    'y = ghp_0123456789abcdefghijklmnopqrstuvwxyzAB',
    'z = AKIAIOSFODNN7EXAMPLE',
    'url = postgres://app:sup3rs3cret@db.internal:5432/app',
    'curl -H "Authorization: Bearer abcdef0123456789abcdef"',
    'deploy --token live-9f8e7d6c5b4a',
    '-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nAAAA\n-----END RSA PRIVATE KEY-----'
  ].join('\n');
  const { text, masked, unbounded } = maskText(source, 'notes.md');
  assert.equal(masked, 7);
  assert.equal(unbounded, false);
  for (const leaked of ['abcdefghijklmnop', 'ghp_', 'AKIA', 'sup3rs3cret', 'abcdef0123456789', 'live-9f8e', 'MIIEow']) assert.ok(!text.includes(leaked), leaked);
  assert.ok(text.includes(`postgres://app:${HIDDEN}@db.internal:5432/app`));
  // A key that opens and never closes cannot be cut out, so the file is not shown at all.
  assert.equal(maskText('-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n', 'notes.md').unbounded, true);
});

test('shell, Dockerfile and unit-file assignments are hidden without quotes', () => {
  const cases = {
    'deploy.sh': ['export DB_PASSWORD=shellpass1234', 'API_TOKEN=${TOKEN:-defaulttoken99}', 'USER_NAME=app', 'PASSWORD=$DB_PASSWORD'],
    Dockerfile: ['ENV DB_PASSWORD=dockerpass123', 'ENV API_TOKEN dockertoken456', 'ENV NODE_ENV production'],
    'app.service': ['Environment=API_TOKEN=unitsecret789']
  };
  for (const [file, lines] of Object.entries(cases)) {
    const { text } = maskText(lines.join('\n'), file);
    for (const leaked of ['shellpass', 'defaulttoken', 'dockerpass', 'dockertoken', 'unitsecret']) assert.ok(!text.includes(leaked), `${file}: ${leaked}`);
    for (const kept of ['USER_NAME=app', 'PASSWORD=$DB_PASSWORD', 'NODE_ENV production']) if (lines.join('\n').includes(kept)) assert.ok(text.includes(kept), `${file}: ${kept}`);
  }
});

test('a settings file hides unquoted secret values, numbers and spaces included', () => {
  const source = ['name: demo', 'password: 12345678', 'api_key: abc def ghi   # rotate me', 'token_type: bearer', 'secret: "a\\"b c"  # kept', "passphrase: 'it''s here'", 'db_password: correct(horse)', 'client_secret: <fill in>'].join('\n');
  const { text, masked, unbounded } = maskText(source, 'config/app.yaml');
  assert.equal(unbounded, false);
  assert.equal(masked, 5);
  // A value runs to the end of its line: what looks like a comment after it may be part of it.
  assert.equal(text, ['name: demo', `password: ${HIDDEN}`, `api_key: ${HIDDEN}`, 'token_type: bearer', `secret: "${HIDDEN}"`, `passphrase: '${HIDDEN}'`, `db_password: ${HIDDEN}`, 'client_secret: <fill in>'].join('\n'));
  // `.properties` has no trailing comments, and a quoted flag value may have spaces in it.
  assert.equal(maskText('db.password=abc #def\n', 'app.properties').text, `db.password=${HIDDEN}\n`);
  // There a value has no quotes of its own either, and blanks alone separate it from its key.
  assert.equal(maskText('db.password "quoted" #GoldBranch49\ndb.pass MarbleLocal83\ndb.note the password policy\n', 'app.properties').text,
    `db.password ${HIDDEN}\ndb.pass ${HIDDEN}\ndb.note the password policy\n`);
  for (const mode of ['mask', 'skip']) assert.equal(maskText('db.password MarbleLocal83\n', 'db.properties').masked, 1, mode);
  assert.equal(maskText('mysql --password "two words" -h db\n', 'run.sh').text, `mysql --password "${HIDDEN}" -h db\n`);
});

test('a header and a named value are hidden wherever they stand in a line', () => {
  const key = 'QWxhZGRpbjpvcGVuIHNlc2FtZQ==';
  // A request file: any scheme, no scheme, a cookie, a key header, a scheme with several parts.
  const http = maskText([`Authorization: ApiKey ${key}`, `Authorization: ${key}`, 'Cookie: session=abc123; csrf=zz9', 'X-Api-Key: 0123456789abcdef',
    `Authorization: Digest username="a", response="${key}"`, 'Authorization: Bearer', 'Accept: */*'].join('\n'), 'requests/search.http');
  assert.equal(http.text, [`Authorization: ApiKey ${HIDDEN}`, `Authorization: ${HIDDEN}`, `Cookie: ${HIDDEN}`, `X-Api-Key: ${HIDDEN}`,
    `Authorization: Digest ${HIDDEN}`, 'Authorization: Bearer', 'Accept: */*'].join('\n'));
  assert.equal(maskText(`curl -H "Authorization: ApiKey ${key}" -H 'Cookie: a=b1234567' https://x\n`, 'run.sh').text,
    `curl -H "Authorization: ApiKey ${HIDDEN}" -H 'Cookie: ${HIDDEN}' https://x\n`);
  // In a URL: a named part of the query, and a token standing where the user does.
  assert.equal(maskText('GET https://x/cb?code=1&access_token=abc123def456&x=1\n//registry.example/:_authToken=abcdef123456\ngit clone https://abcdef0123456789abcdef01@host/o/r.git\ncurl https://user@host/path\nX-Auth: Bearer abcdef0123456789abcdef\nBearer authentication is used\n', 'notes.txt').text,
    `GET https://x/cb?code=1&access_token=${HIDDEN}&x=1\n//registry.example/:_authToken=${HIDDEN}\ngit clone https://${HIDDEN}@host/o/r.git\ncurl https://user@host/path\nX-Auth: Bearer ${HIDDEN}\nBearer authentication is used\n`);
  // A log line: the level before the name takes nothing with it, quoted or not.
  const log = maskText('INFO: password = "MarbleDesk49"\nERROR: password: \'BlueCoffee49\'\nWARN: token = abc123def\nPASS: test_login\n', 'src/debug.log');
  assert.equal(log.text, `INFO: password = "${HIDDEN}"\nERROR: password: '${HIDDEN}'\nWARN: token = ${HIDDEN}\nPASS: test_login\n`);
  assert.equal(maskText('PASSWORD := hunter2\nall: build\n', 'Makefile').text, `PASSWORD := ${HIDDEN}\nall: build\n`);
  // Source code: a default on the next line is found; expressions and messages are left alone.
  assert.equal(maskText('x = os.getenv("DB_PASSWORD",\n    "RealDefault99")\n', 'a.py').text, `x = os.getenv("DB_PASSWORD",\n    "${HIDDEN}")\n`);
  const code = ['headers = {"Authorization": f"Bearer {token}", "authorization": auth_header, authorization: `Bearer ${token}`}',
    'const h = { authorization: req.headers.authorization, cookie: req.headers.cookie };',
    'if (!authorization) throw new Error("no authorization: denied");', 'const password: string = readPassword();',
    'url = f"https://x/cb?access_token={token}&x=1"', 'same = a.token==b.token', 'const trim = (token=>token.trim());', 'login(password=password, token=fetch_token())'].join('\n');
  assert.deepEqual(maskText(code, 'a.js'), { text: code, masked: 0, unbounded: false });
  assert.equal(maskText(`h.set("Authorization", "Basic ${key}")\nconst q = "a=1&password=hunter22&b=2";\n`, 'a.js').text, `h.set("Authorization", "Basic ${HIDDEN}")\nconst q = "a=1&password=${HIDDEN}&b=2";\n`);
  // A string joined to another is one value this cannot cut out: the file is left out.
  for (const joined of ['PASSWORD="abc"\\\n"def"\n', 'password = "abc" + "def"\n', 'password = "abc" "def"\n']) assert.equal(maskText(joined, 'run.sh').unbounded, true, joined);
});

test('a header value goes however the name is joined to it and however the value is written', () => {
  // Every name, quoting, separator, way of writing the value and place it stands in, in the
  // question and in each kind of file: the value is hidden, or the text is refused.
  const value = 'InertSweep61zK';
  const names = ['Authorization', 'proxy-authorization', 'Set-Cookie', 'HTTP_COOKIE'];
  const separators = [': ', ':', ' : ', ' = ', '=', ' := ', ' ||= ', ' ??= ', ' += ', ' /* c */ : ', '\u00a0=\u00a0'];
  const pairs = [' => ', ' -> ', ' to ', ', ', ',', ' ']; // these join a pair only when the name is quoted
  const written = (name) => {
    const cookie = /cookie/i.test(name);
    const lead = cookie ? 'sid=' : 'Basic ';
    const one = `${lead}${value}`;
    const parts = cookie ? `mode=public; sid=${value}` : `Digest username="a", response="${value}"`;
    return [one, `"${one}"`, `'${one}'`, `\`${one}\``, `"${one}",`, `'${one}';`, `("${one}")`, `["${one}"]`, `f"${one}"`, `b"${one}"`, `r'${one}'`, `"""${one}"""`,
      `'${parts}'`, parts, `"${lead}${value}\\"x"`, `${one} trailing words here`,
      `"${lead}" + "${value}"`, `"${lead}" "${value}"`, `"${lead}" +"${value}"`, `'${lead}'+'${value}'`, `'${lead}''${value}'`, `"${lead}""${value}"`,
      `"${lead}%s" % "${value}"`, `'${lead}' . '${value}'`, `"${lead}".concat("${value}")`, `"${lead}{}".format("${value}")`, `\`${lead}\${"${value}"}\``, `f"${lead}{'${value}'}"`,
      `\`${lead}\${encode("${value}")}\``, `f"${lead}{encode(b'${value}').decode()}"`, `"${lead}#{encode('${value}')}"`, `\`${lead}\${fallback ?? "${value}"}\``,
      `${value} and three more words`, `"x-partner-${value}"`, `${value} # issued to this integration`, `fallback // '${one}'`,
      `"" or "${one}"`, `"${lead}" if anonymous else "${one}"`, `anonymous ? "${one}" : ""`, `base64("user:${value}")`,
      `"${lead}"\\\n  "${value}"`, `\n  "${one}"`, `(\n  "${one}"\n)`, `"${lead}" +\n  "${value}"`, `"${lead}"\n  + "${value}"`, `"${lead}"\n  "${value}"`, `\n    ${one}`];
  };
  // A YAML scalar on the lines below its key.
  const blocks = (name) => [`>-\n    ${/cookie/i.test(name) ? 'sid=' : 'Basic '}${value}`, `|\n    ${/cookie/i.test(name) ? 'sid=' : 'Basic '}${value}`];
  const places = [(line) => line, (line) => `  ${line}`, (line) => `{${line}}`, (line) => `h = {${line}, "Accept": "*/*"}`, (line) => `> ${line}`, (line) => `- ${line}`,
    (line) => `it's ${line}`, (line) => `const a = 'x'; ${line}`];
  const quotedPlaces = [(line) => `curl -H "${line.replace(/"/g, '\\"')}" https://example.invalid`, (line) => `curl -H '${line}' https://example.invalid`,
    (line) => `msg = "sent ${line.replace(/"/g, '\\"')}"`, (line) => `x = "\\r\\n${line.replace(/"/g, '\\"')}\\r\\n"`];
  const readers = [['question', true], ['a.txt', false], ['a.yaml', false], ['a.js', false], ['a.py', false]];
  let cases = 0;
  for (const name of names) {
    // The name in quotes, bare, as a key of a table of headers, and in bold.
    const namings = [[`"${name}"`, true], [`'${name}'`, true], [`\`${name}\``, true], [name, false],
      [`headers[ '${name}' ]`, false], [`headers["${name}" /* audit */]`, false], [`**${name}**`, false]];
    for (const [named, quoted] of namings) {
      for (const separator of quoted ? separators.concat(pairs) : separators) {
        for (const text of separator.includes(':') && !separator.includes('=') ? written(name).concat(blocks(name)) : written(name)) {
          // A blank alone joins a quoted name to a string or to a scheme and its value.
          if (separator === ' ' && !/^(?:["'`]|Basic |Digest )/.test(text)) continue;
          // Several lines inside one quoted word are no way to write a header.
          for (const place of text.includes('\n') ? places : places.concat(quotedPlaces)) {
            const line = place(`${named}${separator}${text}`);
            for (const [file, asSettings] of readers) {
              // In source code a bare word is the name of a variable, except in a header written
              // out as `Name: value`.
              if (text.startsWith(`${value} `) && /\.(?:js|py)$/.test(file) && !(named === name && /^ ?: ?$/.test(separator))) continue;
              const result = maskText(line, file, asSettings);
              cases += 1;
              if (!result.unbounded && result.text.includes(value)) assert.fail(`${file}: ${JSON.stringify(line)} -> ${JSON.stringify(result.text)}`);
            }
          }
        }
      }
    }
  }
  assert.ok(cases > 300000, `${cases} cases`);
  // What such a line looks like when no value is written in it stays as it is.
  const plain = ['headers = {"Authorization": f"Bearer {token}", "Cookie": f"sid={session.id}"}', 'const h = { Authorization: `Bearer ${token}`, Cookie: `sid=${sid}` };',
    'h.set("Authorization", "Bearer " + token);', 'auth = request.headers.get("Authorization", "").replace("Bearer ", "")', 'allow_headers=["Authorization", "Content-Type", "X-Requested-With"],',
    'client.get("/me", headers={"Authorization": f"Bearer {tokens[\'access\']}"}).status_code', 'self.assertNotIn("set-cookie", {key.lower() for key in response.headers.keys()})',
    'refresh: str | None = Cookie(default=None, alias="refresh"),', '// authorization: true once the extension has been given a token', 'const c = document.cookie || "";',
    '"Authorization": sign_request(', 'if (!authorization) throw new Error("no authorization: denied");'].join('\n');
  assert.deepEqual(maskText(plain, 'a.py'), { text: plain, masked: 0, unbounded: false });
  const prose = 'Send the `Authorization` header as `Bearer <token>`.\nThe authorization, cookie and token handling is in auth.py.\ncurl -H "Authorization: Bearer $TOKEN" "https://example.invalid/v1"\n| Header | Value |\n| Authorization | Bearer <token> |';
  assert.deepEqual(maskText(prose, 'question', true), { text: prose, masked: 0, unbounded: false });
});

test('the ways a secret is written down in common languages and tools', () => {
  // Every `Leak…` below stands where the README says a value is replaced. A file may also be
  // left out whole; what it may not do is come through with one of them in it.
  const written = [
    ['a.go', 'password := "Leak0001"'],
    ['a.rb', 'config = { \'password\' => \'Leak0002\', :token => "Leak0003" }'],
    ['a.php', '$cfg = [\'password\' => \'Leak0004\']; define(\'DB_PASSWORD\', \'Leak0005\'); $password = \'Leak0006\';'],
    ['a.cs', 'string password = "Leak0007"; var apiKey = @"Leak0008";'],
    ['a.py', 'password = b"Leak0009"\npw = connect(password="Leak0010")\nPASSWORD = \'Leak0011\'  # c'],
    ['a.js', 'const cfg = {\n  password:\n    "Leak0012",\n};\nlet token = `Leak0013`;\npassword += "Leak0014";'],
    ['web.config', '<add key="ApiKey" value="Leak0015"/>\n<add name="x" connectionString="Server=a;Password=Leak0016;"/>'],
    ['app.xml', '<add key="DbPassword" value="Leak0017"/>\n<password>Leak0018</password>\n<setting name="token" value="Leak0019" />'],
    ['k8s.yaml', 'env:\n  - name: DB_PASSWORD\n    value: Leak0020\n  - name: MODE\n    value: prod\n  - name: API_TOKEN\n    value: "Leak0021"'],
    ['main.tf', 'secret = "Leak0022"'],
    ['notes.txt', '{"user":"a","password":"Leak0023"}\nmysql -u root -pLeak0024 db\nPGPASSWORD=Leak0025 psql\npassword="Leak0026"'],
    ['a.sh', 'export TOKEN="Leak0027"\ncurl -u admin:Leak0028 https://x\nmysql --password=Leak0029\nsshpass -p Leak0030 ssh h\nAPI_KEY=Leak0031 ./run\n: "${PASSWORD:=Leak0032}"'],
    ['Dockerfile', 'ENV DB_PASSWORD Leak0037\nARG TOKEN=Leak0038\nENV A=1 SECRET_KEY=Leak0039'],
    ['app.ini', '[db]\npassword = Leak0040 ; note\npwd: Leak0041'],
    ['a.toml', 'password = \'Leak0042\'\n[auth]\ntoken = "Leak0043"'],
    ['a.json', '{\n  "password": "Leak0045",\n  "tokens": ["Leak0046"],\n  "auth": {"secret": "Leak0047"}\n}']
  ];
  for (const [file, text] of written) {
    const result = maskText(text, file);
    assert.ok(result.unbounded || !/Leak\d{4}/.test(result.text), `${file}: ${result.text}`);
  }
  // The same in a question, which is refused when it cannot be cut cleanly.
  const question = maskText('my .env has\nDB_PASSWORD=Leak0033\nand config.json {"apiKey": "Leak0034"}; I ran login --token Leak0035 and got 401 with secret_key: Leak0036', 'question', true);
  assert.deepEqual([question.unbounded, /Leak\d{4}/.test(question.text)], [false, false]);
  // What is not a password stays: a numeric user and group, a prompt for a password, a count.
  const plain = 'docker run -u 1000:1000 img\nmysql -u root -p db\nls -p /tmp\n';
  assert.equal(maskText(plain, 'a.sh').text, plain);
  const workflow = 'with:\n  password: ${{ secrets.DOCKER }}\n  - name: web\n    value: 3\n';
  assert.deepEqual(maskText(workflow, 'deploy.yml'), { text: workflow, masked: 0, unbounded: false });
});

test('a secret whose value cannot be delimited marks the whole file', () => {
  const cannot = [
    'password: |\n  line one\n  line two\n', // block scalar
    'password: &pw |\n  anchored\n', // anchored block
    'secrets:\n  - alpha\n  - beta\n', // nested list
    'token:\n- alpha\n- beta\n', // list at the same indentation
    'token:\n# the real ones\n- alpha\n- beta\n', // the same, with a comment in between
    'db.password=first\\\n  second\n', // a value continued with a backslash
    'token: [a, b]\n', // inline list
    'password: first words\n  continued here\n', // folded plain scalar
    'private_key = """\nabc\n"""\n', // multi-line string
    'password: "never closed\n',
    'password: "abc" + suffix\n', // something after the string
    'db: {user: app, password: inline-secret}\n', // inline mapping
    '<password>\n  multi\n</password>\n'
  ];
  for (const source of cannot) assert.equal(maskText(source, 'values.yaml').unbounded, true, source);
  // Hiding is idempotent: a value this script already hid is not mistaken for a list.
  const once = maskText('password: hunter2hunter2\n', 'values.yaml');
  const twice = maskText(once.text, 'values.yaml');
  assert.deepEqual([twice.unbounded, twice.masked, twice.text], [false, 0, once.text]);
});

test('hiding stays quick on wide lines', () => {
  const wide = `${' '.repeat(4000)}password${' '.repeat(4000)}: ${'a '.repeat(2000)}${' '.repeat(4000)}\n`.repeat(20);
  const started = process.hrtime.bigint();
  maskText(wide, 'wide.yaml');
  maskText(wide, 'wide.py');
  assert.ok(Number(process.hrtime.bigint() - started) / 1e6 < 2000);
});

test('credential-bearing headers, shell words and settings stay out of the handover in both modes', async (t) => {
  const box = sandbox(t);
  const headers = [
    'Authorization: Basic dXNlcjpwYXNz',
    'Authorization: Bearer AlphaBravoCharlie',
    JSON.stringify({ Authorization: 'Digest username="reader", response="InertDigest42"' }),
    "INSERT INTO headers VALUES ('Cookie', 'label=O''Brien; sid=InertSqlCookie19');",
  ].join('\n');
  const escapedHeader = [String.raw`request := "GET / HTTP/1.1\r\nAuthorization: Basic InertEscaped20\r\nAccept: */*\r\n"`,
    String.raw`response := "HTTP/1.1 401\r\nProxy-Authorization: Digest username=domain\\robin, response=InertEvenSlash21\r\n"`,
  ].join('\n');
  const perlHeaders = "my %h = (Authorization => 'Basic InertPerl21', Cookie => 'sid=InertPerl21');\n";
  const assignedHeaders = `session.headers["Authorization"] = "Basic InertPythonHeader17"\naxios.defaults.headers.common['Authorization'] = 'Basic InertAxiosHeader17'\nrequest["Authorization"] = "Token token=InertRubyHeader17"\nheaders["Authorization"] = """Basic InertTriple18"""\nheaders['Proxy-Authorization'] ??= 'Basic InertNullish18'\nheaders.Cookie ||= 'sid=InertLogical18'\nheaders.Cookie ||= ('sid=InertParenCookie19')\nheaders['Proxy-Authorization'] ??= ('Basic InertParenProxy19')\nf'sent Authorization: Basic InertPrefix20'\n`;
  const phpHeaders = "['Authorization' => 'Basic InertPhp19']\n";
  const rubyHeaders = '{"Authorization" => "Basic InertRuby19"}\n';
  const proxyHeaders = 'proxy_set_header Authorization "Basic InertNginxHeader17";\nheader_up Authorization "Basic InertCaddyHeader17"\nRequestHeader set Authorization "Basic InertApacheHeader17"\nheader_up +Authorization "Basic InertCaddyAdd18"\nheader_down +Set-Cookie "sid=InertCaddyCookie18; Path=/"\n';
  const proxyString = 'const conf = `proxy_set_header Cookie sid=InertNginxSource18;`;\n';
  const refusedHeaders = [
    'header_down Set-Cookie "^sid=old$" "sid=InertCaddyReplace18; Path=/"\n',
    'header_down Set-Cookie "^sid=old$" `sid=InertBacktick19; Path=/`\n',
    'header_down Set-Cookie ^sid=old$ sid=InertUnquoted19\n',
    'headers["Authorization"] = """Basic """ "InertSplit19"\n',
    'headers["Authorization"] = ("""Basic """) + "InertGrouped20"\n',
    "headers.Cookie ||= ('lang=en; ') + 'sid=InertJoin20'\n",
    String.raw`INSERT INTO headers VALUES ('Cookie', 'label=O\''Brien; sid=InertSqlSlash20');`,
    'conf = """header_down Set-Cookie "^sid=old$" "sid=InertCaddySource20; Path=/" """\n',
    "curl --future-argument '-H' -u reader:InertUnknown20 https://example.invalid\n",
    "headers.Cookie ||= ('lang=en; ') /* note */ + 'sid=InertCommentJoin21'",
    "headers.Authorization ??= ('Basic ')\u00a0+ 'InertSpaceJoin21'",
    String.raw`INSERT INTO headers VALUES ("Cookie", "label=O\""Brien; sid=InertSqlDouble21");`,
    String.raw`const config = 'host {\nheader_down Set-Cookie "^sid=old$" "sid=InertCaddyEscaped21"\n}';`,
    `"Authorization": 'Digest username="O\\''Brien", realm="r", response="InertYaml22"'`,
    "Cookie: 'mode'=public; sid=InertRawCookie22",
    "Set-Cookie: 'sid'=InertSetCookie22; Path=/",
    "headers['Authorization'] = /* request default */ 'Basic InertComment22';",
    "headers.Cookie =\u00a0'sid=InertNbsp22';",
    'val headers = mapOf("Authorization" to "Basic InertKotlin22")',
    'basicRequest.headers(Map("Authorization" -> "Basic InertScala22"))',
    '(http/get url {:headers {"Authorization" "Basic InertClojure22"}})',
    '"{\\"Authorization\\": \\"Basic InertEscapedJson22\\"}"',
    '| Authorization | Bearer InertTable22 |',
    'headers = {"Authorization":\n    "Basic InertNextLine22"}',
    'Authorization: {InertBrace22}',
    "headers[ 'Cookie' ] = 'sid=InertBrackets23';",
    "headers['Cookie' /* audit */] = 'sid=InertAudit23';",
    '- **Cookie**: `sid=InertBold23`',
    'Cookie,sid=InertCsv23',
    'Set-Cookie\tsid=InertTsv23; Path=/',
    'curl -HCookie:sid=InertCurlAttach23 https://example.invalid/status',
    'curl --cookie "sid=InertFlag23" https://example.invalid/status',
    'headers.Cookie = `sid=${encodeURIComponent("InertEncode23")}`;',
    'headers.Authorization = `Basic ${btoa("reader:InertBtoa23")}`;',
    'headers = {"Authorization": f"Basic {b64encode(b\'reader:InertBytes23\').decode()}"}',
    "$r->header('Cookie', $cached // 'sid=InertPerlDefault23');",
    'Authorization: "x-partner-InertPartner23"',
    'Authorization: InertOpaque23 # issued to this integration',
    'I send Authorization: InertWords23 and get 401',
    '/* Cookie: mode=public */ const db_password =\n  "InertTailKey23";',
    'Captured scheme and bytes: Basic cmVhZGVyOmNhZsOpMjM=',
    'An empty user name: bAsIc OkluZXJ0RW1wdHkyMw==',
    '<tr><td>Authorization</td><td>Basic InertCell24</td></tr>',
    '<b>Cookie</b>: sid=InertTag24',
    'Authorization: Basic\n  InertFold24',
    'headers = {\n  "Authorization":  # prod\n    "Token InertBelow25",\n}',
    'Authorization, Digest response="InertSpaced24"',
    'Cookie\tauth+session=InertPlusCell24',
    '<tr><td>Authorization</td><td>InertHtmlTable24</td></tr>',
    'curl -sHCookie:sid=InertCurlBundle24 https://example.invalid/status',
    `curl -HProxy-Authorization:'Digest username="reader", response="InertCurlProxy24"' https://example.invalid/status`,
    `curl --cookie "user'sid=InertCookieApostrophe24" https://example.invalid/status`,
    "curl --cookie $'sid=InertCurlAnsi24' https://example.invalid/status",
    'headers.Authorization = `Bearer ${612905738}`;',
    'headers.Cookie = `sid=${String(924613708)}`;',
    "$r->header('Cookie', $cached // q{sid=InertDefined24});",
    'Captured scheme and bytes: Basic cmVhZGVyOmNhZukyNA== and Basic dTo=',
    "const raw = 'Authorization: cafeebabeecadeaffeefdeadfedecadeb';",
  ];
  // Read as settings: in a question, and in a file that is one.
  const refusedSettings = {
    'probe.ini': '[probe]\nname: Authorization\n; local probe\nvalue: Digest username="reader", response="InertIni23"',
    'trace.xml': '<entry>trace: <token> InertXmlEnd23 </token ></entry>',
    'web.config': '<add key="Authorization" value="Basic InertAttr24"/>\n<Authorization>Basic InertElement24</Authorization>\n<Cookie>\n  sid=InertLines24\n</Cookie>',
    'cookies.config': '<Cookie version="1">sid=InertXmlConfig24</Cookie>\n<Cookie >sid=InertXmlSpace24</Cookie>\n<entry name=" Cookie " value="sid=InertTyped24"/>',
    'payload.xml': '<token><![CDATA[</token>InertCdataEnd24]]></token>',
    'comment.xml': '<Cookie><!-- literal </Cookie> -->\nsid=InertCommentEnd24</Cookie>',
    'probe.yaml': '- name: Cookie\n  value: "{{ cookie | default(\'sid=InertJinjaDefault24\') }}"\n',
    'truncated.xml': '<service>\n  <token>\n    InertTruncated24',
    'element.md': '<Cookie domain="example.invalid">sid=InertElementAttr25</Cookie>', // in source code `<Cookie>` is a type
  };
  const shell = "curl --proxy1.0 '--' -u reader:InertProxyOption21 https://example.invalid\ncurl -u reader:635184 https://example.invalid\nmysql -p'InertMysql73'\nsshpass -p 'Forest Meadow InertGap73' ssh example.invalid\nsshpass -P 'Unlock prompt:' -p 'InertPrompt91' ssh example.invalid\nsshpass -vP 'Unlock prompt:' -vpInertBundled91 ssh example.invalid\nsshpass -vP 2>&1 'Unlock prompt:' -vp 'InertFdPrompt10' ssh example.invalid\nsshpass '-vP' 'Unlock prompt:' '-vp' 'InertQuoted10' ssh example.invalid\ncurl -sS 2>&1 -u reader:InertRedirect42 https://example.invalid\ncurl -su reader:InertBundle17 https://example.invalid\ncurl -fsSLureader:InertAttached17 https://example.invalid\nprobe=$(curl -u reader:InertSubstitution17 https://example.invalid)\ncurl -w '--' -u reader:InertWrite18 https://example.invalid\ncurl -A '-su' -u reader:InertAgent18 https://example.invalid\ncurl --data-ascii '--' -u reader:InertBody19 https://example.invalid\ncurl --url-query '-su' -u reader:InertQuery19 https://example.invalid\ncurl --trace-ascii '-w' -u reader:InertTrace20 https://example.invalid\ncurl --abstract-unix-socket '-H' -u reader:InertSock20 https://example.invalid\ncurl --basic -u reader:InertBasic20 https://example.invalid\n";
  const yaml = '- name: DB_PASSWORD # present in this environment\n  # configured locally\n  value: InertYaml42\n- name: &dbvar DB_PASSWORD\n  value: InertAnchor42\n- name: !!str "DB_PASSWORD"\n  value: InertTag42\n- run: "curl -u reader:InertCI42 https://example.invalid"\n';
  const tags = '<add key="ApiKey"\n     value="InertXml42"/>\n<add value="InertOrder42" key="ApiKey"/>\n<input type=hidden disabled name="token" value="InertForm91">\n<설정 key="ApiKey" value="InertConfig91"/>\n<meta-data android:name="com.acme.gateway.API_KEY" android:value="InertMobile91"/>\n<add key="ApiKey" value="InertRuntime10" ui:value="plain-preview"/>\n<add ui:value="reversed-preview" value="InertReversed10" key="ApiKey"/>\n<meta android:name="API_KEY" android:value="InertAndroid10" tools:value="tools-preview"/>\n<input title="remaining < 3" name="token" value="InertAttrText10">\n<input name="token"><input name="theme" value="ordinary-indigo">\n';
  const plain = 'docker run --user appuser:appgroup image\nsshpass -e ssh -p 2222 reader@example.invalid\nheader_down -Set-Cookie # cache without upstream cookies\n';
  const functions = 'def label():\n    name = "token"\n    return name\n\ndef theme():\n    value = "ocean-blue"\n    return value\n';
  box.put('src/requests.txt', headers);
  box.put('src/http.go', escapedHeader);
  const ordinaryArrow = `['blue', 'green'].map(cookie => 'ordinary-label-20');\n`;
  box.put('src/callback.js', ordinaryArrow);
  box.put('src/client.py', assignedHeaders);
  box.put('src/client.php', phpHeaders);
  box.put('src/client.pl', perlHeaders);
  box.put('src/client.rb', rubyHeaders);
  box.put('src/proxy.conf', proxyHeaders);
  box.put('src/proxy.js', proxyString);
  for (const [index, sample] of refusedHeaders.entries()) box.put(`src/header-ambiguous-${index}.txt`, sample);
  // The same lines as source code, where an expression after the name is left alone.
  for (const [index, sample] of refusedHeaders.entries()) box.put(`src/header-ambiguous-${index}.js`, sample);
  for (const [name, sample] of Object.entries(refusedSettings)) box.put(`src/${name}`, sample);
  box.put('src/commands.sh', shell);
  box.put('src/deployment.yaml', yaml);
  box.put('src/tags.txt', tags);
  box.put('src/operations.sh', plain);
  box.put('src/theme.py', functions);
  await box.ready();
  const secret = /dXNlcjpwYXNz|AlphaBravoCharlie|635184|Inert(?:Digest42|Mysql73|Gap73|Yaml42|Xml42|Redirect42|Anchor42|Tag42|CI42|Order42|Prompt91|Bundled91|Form91|Config91|Mobile91|Runtime10|Reversed10|Android10|AttrText10|FdPrompt10|Quoted10|PythonHeader17|AxiosHeader17|RubyHeader17|NginxHeader17|CaddyHeader17|ApacheHeader17|Bundle17|Attached17|Substitution17|Triple18|Nullish18|Logical18|CaddyAdd18|CaddyCookie18|NginxSource18|CaddyReplace18|Write18|Agent18|Php19|Ruby19|SqlCookie19|ParenCookie19|ParenProxy19|Backtick19|Unquoted19|Split19|Body19|Query19|Grouped20|Join20|SqlSlash20|CaddySource20|Unknown20|Trace20|Sock20|Basic20|Escaped20|Prefix20|EvenSlash21|Perl21|CommentJoin21|SpaceJoin21|SqlDouble21|CaddyEscaped21|ProxyOption21|Yaml22|RawCookie22|SetCookie22|Comment22|Nbsp22|Kotlin22|Scala22|Clojure22|EscapedJson22|Table22|NextLine22|Brace22|Brackets23|Audit23|Bold23|Csv23|Tsv23|CurlAttach23|Flag23|Encode23|Btoa23|Bytes23|PerlDefault23|Partner23|Opaque23|Words23|TailKey23|Ini23|XmlEnd23|Cell24|Tag24|Fold24|Attr24|Element24|Lines24|Below25|Spaced24|PlusCell24|HtmlTable24|CurlBundle24|CurlProxy24|CookieApostrophe24|CurlAnsi24|Defined24|ElementAttr25|XmlConfig24|XmlSpace24|Typed24|Second24|CdataEnd24|CommentEnd24|JinjaDefault24|Truncated24)|cmVhZGVyOmNhZsOpMjM|OkluZXJ0RW1wdHkyMw|612905738|924613708|cmVhZGVyOmNhZukyNA|dTo=|cafeebabeecadeaffeefdeadfedecadeb/;
  const limit = { WEB_PRO_MAX_PER_DAY: '500' };
  for (const mode of ['mask', 'skip']) {
    // Written so that the end of the value is hard to tell: hidden to the end of the line, or
    // the question is refused. Either way the value does not go. A question is read the same
    // way in both modes.
    for (const question of mode === 'mask' ? refusedHeaders.concat(Object.values(refusedSettings)) : []) {
      const awkward = await box.run(['ask', 'src', '--project', box.project, '--question', question, '--secrets', mode, '--json'], limit);
      if (awkward.code === 0) {
        assert.doesNotMatch(box.works().at(-1).goal, secret, question);
        assert.doesNotMatch(awkward.json.question_preview, secret, question);
      } else assert.deepEqual([awkward.code, awkward.json.error.code], [4, 'MESSAGE_SECRET'], question);
    }
    const result = await box.run(['ask', 'src', '--project', box.project, '--question', `${headers}\n${escapedHeader}\n${assignedHeaders}\n${phpHeaders}\n${perlHeaders}\n${rubyHeaders}\n${proxyHeaders}\n${proxyString}\n${shell}\n${tags}`, '--context', `The server doesn't accept the Authorization: header.\n${yaml}`, '--secrets', mode, '--json'], limit);
    assert.equal(result.code, 0, result.stderr);
    const work = box.works().at(-1);
    assert.doesNotMatch(work.goal, secret);
    assert.doesNotMatch(result.json.question_preview, secret);
    assert.doesNotMatch(result.json.advice, secret);
    assert.ok(result.json.advice.includes(plain));
    assert.ok(result.json.advice.includes(functions));
    assert.ok(result.json.advice.includes(ordinaryArrow));
    if (mode === 'mask') {
      for (const plainValue of ['plain-preview', 'reversed-preview', 'tools-preview', 'ordinary-indigo']) assert.ok(result.json.advice.includes(plainValue), plainValue);
    }
    assert.ok(result.json.files >= (mode === 'mask' ? 14 : 3), `${mode}: ${result.json.files} files`);
  }
});

test('ambiguous tag boundaries never hand over a partly inspected document', async (t) => {
  const box = sandbox(t);
  const page = '<form><input type="hidden" name="token" value="InertBoundary11"></form>\n<button aria-label=\'>\'>Next</button>\n';
  const script = '<script>const prefix = "<option value=\'";</script>\n' + page;
  const comment = '<!-- template fragment: <option value=\' -->\n' + page;
  const literal = '<iframe srcdoc=\'<form><input name="token" value="InertFrame11"></form>\'></iframe>\n';
  const encoded = '<iframe srcdoc="&lt;input name=token value=InertEntity11&gt;"></iframe>\n' +
    '<iframe srcdoc=Preview\u00a0&lt;input&#32;name&#61;token&#32;value&#61;InertNbsp12&gt;></iframe>\n' +
    '<iframe src=/preview?mode=inline srcdoc="&lt;input name=token value=InertAdjacent12&gt;"></iframe>\n' +
    '<iframe srcdoc={title}&lt;input&#32;name&#61;token&#32;value&#61;InertBody16&gt;></iframe>\n' +
    '<input name=token value={team}InertForm16>\n' +
    '<input type=hidden name=token value={InertHtmlMember18.ref}/>\n' +
    '<input name=token value={InertHtmlLines18\n .part}>\n' +
    '<input name="token" value="{InertQuotedForm20}">\n';
  const shadowedForm = '<script>const prefix = "<iframe srcdoc=\'";</script>\n' +
    '<form><button aria-label=\'> Next page\' name="token" value="InertPage12">Next</button></form>\n';
  const shadowedFrame = '<!-- <iframe srcdoc=\' -->\n<iframe title=\'> Preview\' srcdoc="&lt;input name=token value=InertShadow12&gt;"></iframe>\n';
  const directiveEncoded = '<iframe srcdoc="&lt;input name=token value=InertEncodedView13&gt;" v-bind:[`data-${field}`]="label"></iframe>\n';
  const directiveLiteral = '<iframe v-bind:[`data-${field}`]="label" srcdoc=\'<textarea name="token">InertLiteralView13</textarea>\'></iframe>\n';
  const typed = '<iframe {...defaults<PreviewProps>()} srcDoc="&lt;input name=token value=InertTyped14&gt;"></iframe>\n';
  const compare = '<iframe {...(width<breakpoint?compact:wide)} srcDoc="&lt;input name=token value=InertCompare14&gt;"></iframe>\n';
  const publicText = '<add key="R&amp;D" value="CostCenterBlue"/>\n<div title="remaining <\u00a03 items">Items</div>\n<button onClick={actions\n  .확인}>OK</button>\n';
  const jsxLiteral = `pane.innerHTML = '<input name="token" value={InertTsxLiteral19.ref}/>';\n`;
  const mixedMarkup = '<script type="text/babel">\nconst node = <iframe title= // width > 640\n  "compact" srcDoc="&lt;input name=token value=InertMixed19&gt;" />;\n</script>\n';
  const escapedScript = '<script type="text/babel">\n// <!-- <script> </script>\nconst node = <iframe title= //cdn.example.invalid > 640\n  "compact" srcDoc="&lt;input name=token value=InertScript20&gt;" />;\n</script>\n';
  const svgScript = '<svg><script><![CDATA[\n// note: </script>\n]]></script></svg>\n<iframe title= //cdn.example.invalid > 640\n  "preview" srcDoc="&lt;input name=token value=InertCdata21&gt;" />';
  const plainUrl = '<script><!--\nvoid 0;\n//--></script>\n<img src=//cdn.example.invalid/logo.svg alt="Company logo">\n<img src=//localhost:8080/logo.svg>\n<img src=//[::1]:8080/logo.svg>\n';
  const typeDeclaration = 'function keys<T extends Record<string, unknown>>(row: T) { return Object.keys(row); }\n' +
    'const keysOf = <T extends Record<string, 점수>>(row: T) => Object.keys(row);\n';
  const typescript = [
    '<iframe onLoad={() => notify()} srcDoc="&lt;input name=token value=InertLoad15&gt;"></iframe>',
    '<iframe {...(width > breakpoint ? wide : narrow)} srcDoc=\'<input name="token" value="InertWide15">\'></iframe>',
    '<iframe {...defaults<\nPreviewProps>()} srcDoc="&lt;input name=token value=InertMultiline15&gt;"></iframe>',
    '<Preview<FrameProps> srcDoc="&lt;input name=token value=InertGeneric15&gt;" />',
    '<Preview<\n  FrameProps\n> srcDoc="&lt;input name=token value=InertGenericWrap16&gt;" />',
    '<iframe /* wide layout > 640 */ srcDoc="&lt;input name=token value=InertComment16&gt;" />',
    '<input type={kind}name="token" value="InertField17" />',
    '<iframe title={heading}srcDoc="&lt;input name=token value=InertFrame17&gt;" />',
    '<input type={kind}name = "token" value="InertSpaceField18" />',
    '<iframe title={heading}srcDoc = "&lt;input name=token value=InertSpaceFrame18&gt;" />',
    '<input type={kind}name \u00a0= "token" value="InertNbspField19" />',
    '<iframe title={heading}srcDoc \u2028= "&lt;input name=token value=InertLineSeparator19&gt;" />',
    '<input type={kind} name\u00a0= "token" value="InertNameSpace20" />',
    '<iframe title={heading} srcDoc\u2028= "&lt;input name=token value=InertSourceSpace20&gt;" />',
    '<input\u00a0name="token" value="InertTagGap21" />',
    '<iframe srcDoc=\u00a0"&lt;textarea name=token&gt;InertValueGap21&lt;/textarea&gt;" />',
    '<input\ufeffname = "token" value="InertFeff22" />',
    '<iframe\u1680srcDoc = "&lt;textarea name=token&gt;InertOgham22&lt;/textarea&gt;" />',
    '<iframe title= /* width > 640 */ "preview" srcDoc="&lt;input name=token value=InertCommentValue17&gt;" />',
    '<iframe title={heading}/* width > 640 */ srcDoc="&lt;input name=token value=InertCommentTail17&gt;" />',
  ];
  const aliases = '<!DOCTYPE settings [<!ENTITY property.name "ApiKey"><!ENTITY property-name "ApiKey">]>\n' +
    '<settings><add key="R&amp;D.&property.name;" value="InertDot15"/><add key="R&amp;D.&property-name;" value="InertHyphen15"/></settings>\n';
  box.put('src/script.html', script + shadowedForm);
  box.put('src/comment.html', comment);
  box.put('src/shadow.html', shadowedFrame);
  box.put('src/literal.html', literal);
  box.put('src/literal-directive.html', directiveLiteral);
  box.put('src/encoded.html', encoded);
  box.put('src/encoded-directive.html', directiveEncoded + '<add key="to&#107;en" value="InertEntityName14"/>\n');
  box.put('src/typed.tsx', typed);
  box.put('src/compare.tsx', compare);
  box.put('src/ordinary.txt', publicText);
  box.put('src/ordinary.ts', typeDeclaration);
  box.put('src/literal.tsx', jsxLiteral);
  box.put('src/mixed.html', mixedMarkup);
  box.put('src/escaped-script.html', escapedScript);
  box.put('src/svg-script.html', svgScript);
  box.put('src/logo.html', plainUrl);
  box.put('src/aliases.xml', aliases);
  for (const [index, sample] of typescript.entries()) box.put(`src/expression-${index}.tsx`, sample);
  await box.ready();
  const ask = (mode, question, context) => box.run(['ask', 'src', '--project', box.project, '--question', question, ...(context ? ['--context', context] : []), '--secrets', mode, '--json']);
  for (const mode of ['mask', 'skip']) {
    for (const refused of [await ask(mode, script), await ask(mode, 'What does the form do?', comment),
      await ask(mode, literal), await ask(mode, shadowedForm), await ask(mode, 'What does the form do?', shadowedFrame),
      await ask(mode, 'What does the frame do?', directiveLiteral), await ask(mode, typed),
      await ask(mode, 'What does the frame do?', compare)]) {
      assert.deepEqual([refused.code, refused.json.error.code], [4, 'MESSAGE_SECRET']);
    }
    for (const sample of [...typescript, mixedMarkup, escapedScript]) {
      const refused = await ask(mode, 'What does the frame do?', sample);
      assert.deepEqual([refused.code, refused.json.error.code], [4, 'MESSAGE_SECRET']);
    }
    const result = await ask(mode, encoded + directiveEncoded + aliases, publicText + typeDeclaration);
    assert.equal(result.code, 0, result.stderr);
    for (const text of [box.works().at(-1).goal, result.json.question_preview, result.json.advice]) {
      assert.doesNotMatch(text, /Inert(?:Boundary11|Frame11|Entity11|Nbsp12|Adjacent12|Page12|Shadow12|EncodedView13|LiteralView13|Typed14|Compare14|EntityName14|Load15|Wide15|Multiline15|Generic15|Dot15|Hyphen15|Body16|Form16|GenericWrap16|Comment16|Field17|Frame17|CommentValue17|CommentTail17|HtmlMember18|HtmlLines18|SpaceField18|SpaceFrame18|NbspField19|LineSeparator19|TsxLiteral19|Mixed19|QuotedForm20|NameSpace20|SourceSpace20|Script20|TagGap21|ValueGap21|Cdata21|Feff22|Ogham22)/);
    }
    assert.ok(result.json.advice.includes(publicText));
    assert.ok(result.json.advice.includes(typeDeclaration));
    assert.ok(result.json.advice.includes(plainUrl));
    assert.doesNotMatch(result.json.advice, /(?:script|comment|shadow|literal|literal-directive|mixed)\.html|(?:typed|compare|expression-\d+)\.tsx/);
    assert.equal(result.json.files, mode === 'mask' ? 7 : 3);
  }
  assert.equal(box.calls('work start'), 2);
});

// ---- choosing files -----------------------------------------------------------------------------

test('only what the patterns name is shown, and refused names never are', async (t) => {
  const box = sandbox(t);
  for (const [rel, text] of Object.entries({
    'src/a.py': 'print(1)\n', 'src/deep/b.py': 'print(2)\n', 'src/tokenizer.py': 'pass\n', 'other/c.py': 'print(3)\n',
    'src/.env': 'KEY=1\n', 'src/.env.example': 'KEY=\n', 'src/env.production': 'KEY=1\n', 'src/.env.d/local': 'KEY=1\n',
    'src/.envrc': 'export KEY=1\n', 'src/.env-prod': 'KEY=1\n', 'src/.env_local': 'KEY=1\n', 'src/env.qa': 'KEY=1\n', 'src/env.uat': 'KEY=1\n',
    'src/id_rsa': 'key\n', 'src/api-keys.json': '{}\n', 'src/server.crt': 'cert\n', 'src/prod_dump.sql': 'INSERT\n', 'src/app.sqlite-wal': 'x\n',
    'src/tokens.json': '{}\n', 'src/token.txt': 'x\n', 'src/passwords/list.txt': 'x\n',
    'src/node_modules/x/index.js': '1\n', 'src/.GIT/config': '1\n',
    // Named like the above, and ordinary code all the same.
    'src/env/config.py': 'x = 1\n', 'src/env_utils.py': 'x = 1\n', 'src/env.py': 'x = 1\n', 'src/tokens.py': 'x = 1\n', 'src/design-tokens/colors.css': 'a{}\n'
  })) box.put(rel, text);
  box.put('src/blob.bin', Buffer.from([1, 0, 2]));
  fs.writeFileSync(path.join(box.project, '.git'), 'gitdir: /somewhere/else/.git/worktrees/project\n'); // a linked worktree
  const plan = await scope(box.project, ['src', '.git']);
  assert.deepEqual(shown(plan), ['src/a.py', 'src/deep/b.py', 'src/design-tokens/colors.css', 'src/env.py', 'src/env/config.py', 'src/env_utils.py', 'src/tokenizer.py', 'src/tokens.py']);
  for (const rel of ['.git', 'src/.env', 'src/.env.example', 'src/env.production', 'src/env.qa', 'src/env.uat', 'src/.env.d', 'src/.envrc', 'src/.env-prod', 'src/.env_local', 'src/id_rsa', 'src/api-keys.json',
    'src/server.crt', 'src/prod_dump.sql', 'src/app.sqlite-wal', 'src/tokens.json', 'src/token.txt', 'src/passwords', 'src/node_modules', 'src/.GIT']) {
    assert.equal(reason(plan, rel), 'denied_name', rel);
  }
  assert.equal(reason(plan, 'src/blob.bin'), 'binary');
  // Naming a refused file directly does not show it either, and a missing one says so.
  const direct = await scope(box.project, ['src/.env', 'src/node_modules/x/index.js', 'src/nothing.py']);
  assert.deepEqual(shown(direct), []);
  assert.equal(reason(direct, 'src/nothing.py'), 'missing');
});

test('globs stay inside the project and inside one name unless ** is used', async (t) => {
  const box = sandbox(t);
  box.put('src/a.ts', '1\n');
  box.put('src/deep/b.ts', '2\n');
  box.put('src/deep/c.md', '3\n');
  assert.deepEqual(shown(await scope(box.project, ['src/*.ts'])), ['src/a.ts']);
  assert.deepEqual(shown(await scope(box.project, ['src/**/*.ts'])), ['src/a.ts', 'src/deep/b.ts']);
  assert.deepEqual(shown(await scope(box.project, ['**/*.md'])), ['src/deep/c.md']);
  assert.deepEqual(shown(await scope(box.project, ['s?c/d*p/?.ts'])), ['src/deep/b.ts']);
  for (const bad of ['../x', '/etc/passwd', 'src/../../x', '~/x', '.', 'C:/x', '*', '**', '**/*', '*/*']) {
    await assert.rejects(scope(box.project, [bad]), { code: 'SCOPE_INVALID' }, bad);
  }
});

test('an excluded folder stays excluded for files named inside it', async (t) => {
  const box = sandbox(t);
  box.put('src/a.py', '1\n');
  box.put('src/private/b.py', '2\n');
  box.put('src/gen/out/c.py', '3\n');
  const plan = await scope(box.project, ['src', 'src/private/b.py', 'src/gen/out/c.py'], { exclude: ['src/private', 'src/g*'] });
  assert.deepEqual(shown(plan), ['src/a.py']);
  assert.equal(reason(plan, 'src/private/b.py'), 'excluded');
  assert.equal(reason(plan, 'src/gen/out/c.py'), 'excluded');
});

test('links are not followed, by either kind', async (t) => {
  const box = sandbox(t);
  const outside = path.join(box.root, 'outside');
  fs.mkdirSync(outside);
  fs.writeFileSync(path.join(outside, 'private.txt'), 'outside\n');
  box.put('src/a.py', '1\n');
  box.put('src/twice.txt', 'linked\n');
  fs.symlinkSync(path.join(outside, 'private.txt'), path.join(box.project, 'src', 'link.txt'));
  fs.symlinkSync(outside, path.join(box.project, 'src', 'dir'));
  fs.linkSync(path.join(box.project, 'src', 'twice.txt'), path.join(box.project, 'src', '.env.local'));
  const plan = await scope(box.project, ['src', 'src/dir/private.txt']);
  assert.deepEqual(shown(plan), ['src/a.py']);
  assert.equal(reason(plan, 'src/link.txt'), 'symlink');
  assert.equal(reason(plan, 'src/dir'), 'symlink');
  assert.equal(reason(plan, 'src/dir/private.txt'), 'symlink');
  assert.equal(reason(plan, 'src/twice.txt'), 'hard_link');
});

test('limits, operator-denied names, odd names and files left out for their contents', async (t) => {
  const box = sandbox(t);
  box.put('a/1.txt', 'x'.repeat(600));
  box.put('a/2.txt', 'y'.repeat(600));
  box.put('a/3.txt', 'z'.repeat(10));
  box.put('a/values.yaml', 'password: |\n  multi\n  line\n');
  box.put('a/conf.py', 'password = "hunter2hunter2"\n');
  box.put('.agentstate/log.txt', 'x\n');
  box.put('caf\u0065\u0301/x.txt', 'x\n'); // "café" spelled with a combining accent
  box.put('odd/line\nbreak.txt', 'x\n');
  const limited = await scope(box.project, ['a/*.txt'], { maxBytes: 1024 });
  assert.deepEqual(shown(limited), ['a/1.txt']);
  assert.equal(reason(limited, 'a/2.txt'), 'byte_limit');
  assert.equal(reason(limited, 'a/3.txt'), 'byte_limit');
  assert.equal((await scope(box.project, ['a'], { maxFiles: 2 })).files.length, 2);
  const contents = await scope(box.project, ['a/values.yaml', 'a/conf.py']);
  assert.deepEqual(shown(contents), ['a/conf.py']);
  assert.equal(reason(contents, 'a/values.yaml'), 'secret_content');
  assert.equal(reason(await scope(box.project, ['a/conf.py'], { secrets: 'skip' }), 'a/conf.py'), 'secret_content');
  assert.deepEqual(shown(await scope(box.project, ['.agentstate'], { denyNames: ['.AgentState'] })), []);
  assert.deepEqual(shown(await scope(box.project, ['caf\u0065\u0301'], { denyNames: ['caf\u00e9'] })), []);
  assert.equal(reason(await scope(box.project, ['odd']), 'odd/line?break.txt'), 'unsafe_name');
  await assert.rejects(scope(path.join(box.project, 'a'), ['1.txt'], { denyNames: ['project'] }), { code: 'SCOPE_INVALID' });
});

// ---- what the queue says ------------------------------------------------------------------------

test('a message counts as unsent only when the queue proves it', () => {
  const config = { stateDir: '/state' };
  const record = { id: 'ask-1', work_id: 'work-1', start: 'accepted' };
  const state = (row) => queueState(config, row ? [{ id: 'ask-1', workInput: { workId: 'work-1' }, ...row }] : [], record).state;
  assert.equal(state(null), 'absent');
  assert.equal(queueState(config, null, record).state, 'unreadable');
  assert.equal(state({ state: 'queued' }), 'waiting');
  assert.equal(state({ state: 'tool' }), 'waiting');
  assert.equal(state({ state: 'browser', requiresAuthorization: true }), 'waiting');
  assert.equal(state({ state: 'browser', requiresAuthorization: true, sendAuthorizedAt: 5 }), 'held');
  assert.equal(state({ state: 'browser' }), 'held'); // taken the older way, with no separate last permission
  assert.equal(state({ state: 'queued', sendAuthorizedAt: 5 }), 'held');
  assert.equal(state({ state: 'cancelled', sendAuthorizedAt: 5 }), 'held');
  assert.equal(state({ state: 'cancelled', owner: 'page-1' }), 'held'); // a page had it, unfenced
  assert.equal(state({ state: 'cancelled', owner: 'page-1', requiresAuthorization: true }), 'absent');
  assert.equal(state({ state: 'cancelled' }), 'absent');
  assert.equal(state({ state: 'cancelled', messageId: 'm' }), 'absent'); // a message id alone is not a receipt
  assert.equal(state({ state: 'cancelled', messageId: 'm', deliveredAt: 9 }), 'sent');
  assert.equal(state({ state: 'sent' }), 'sent');
  // Only the row queued under the ask's own id is its message.
  assert.equal(queueState(config, [{ id: 'other', sessionId: 'ask-1', workInput: { workId: 'work-1' }, state: 'queued' }], record).state, 'absent');
  // And only when it is the ask's work that it names: the id can be another work's as well.
  assert.equal(state({ state: 'sent', workInput: { workId: 'work-2' } }), 'absent');
  // An ask the daemon was never asked to take, or refused, has no message there at all.
  const last = 'Complete the work with work_checkpoint complete:true.';
  const own = `What is wrong?\n\nWork: work-9\nOriginal checkout: /state/asks/ask-1/copy\n${last}`;
  for (const start of ['never', 'refused']) {
    assert.equal(queueState(config, [{ id: 'ask-1', state: 'sent', text: own }], { id: 'ask-1', start }).state, 'absent', start);
    assert.equal(queueState(config, null, { id: 'ask-1', start }).state, 'absent', start);
  }
  // While the work is not known, the row is the ask's when what the daemon itself puts at
  // the end of the message names this ask's copy as the project. The same message from
  // another project, under the same id, is somebody else's; and so is a message that only
  // quotes those lines further up.
  const unanswered = (row, at = config) => queueState(at, [{ id: 'ask-1', sessionId: 'ask-1', opening: true, workInput: { workId: 'work-9' }, state: 'queued', ...row }], { id: 'ask-1', start: 'unanswered' }).state;
  assert.equal(unanswered({ text: own }), 'waiting');
  // (An instruction to some work, under the same id and ending the same way, is not an
  // opening message, and not in the chat this ask's would be in.)
  assert.equal(unanswered({ text: own, opening: undefined }), 'absent');
  assert.equal(unanswered({ text: own, sessionId: 'another-chat' }), 'absent');
  assert.equal(unanswered({ text: `What is wrong?\n\nWork: work-9\nOriginal checkout: /somewhere/else\n${last}` }), 'absent');
  assert.equal(unanswered({ text: `Last time it said:\n${own}\n\nWork: work-9\nOriginal checkout: /somewhere/else\n${last}` }), 'absent');
  assert.equal(unanswered({ text: `What is wrong?\n\nOriginal checkout: /state/asks/ask-1/copy-of-another\n${last}` }), 'absent');
  assert.equal(unanswered({}), 'absent');
  // A state folder with a new line in its name is still a state folder.
  assert.equal(unanswered({ text: `Q\n\nOriginal checkout: /sta\nte/asks/ask-1/copy\n${last}` }, { stateDir: '/sta\nte' }), 'waiting');
});

// ---- one question, end to end against the fake daemon -------------------------------------------

test('ask shows a masked copy, returns the advice, and removes the copy', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const result = await box.run(['ask', 'src', '--project', box.project, '--question', 'Why does it hang? url=postgres://app:pw-in-question@db/app', '--context', 'Tried restarting.']);
  assert.equal(result.code, 0, result.stderr);
  // The fake model's advice is what it could read: the named file, masked, and nothing else.
  assert.match(result.stdout, /^ADVICE\nfiles: src\/app\.py\n/);
  assert.ok(result.stdout.includes(`db_password = "${HIDDEN}"`));
  for (const leaked of ['hunter2', 'topsecretvalue', 'never named']) assert.ok(!result.stdout.includes(leaked), leaked);
  const [work] = box.works();
  assert.notEqual(work.project, box.project);
  assert.ok(work.project.startsWith(box.state));
  assert.equal(work.reasoning, 'pro');
  assert.ok(work.goal.includes('Why does it hang?') && work.goal.includes('Tried restarting.') && work.goal.includes('work_checkpoint'));
  assert.ok(!work.goal.includes(box.project), 'the message does not name the real project folder');
  assert.ok(!work.goal.includes('pw-in-question'), 'a credential in the question is hidden too');
  // Nothing of the copy is left: not this script's, not the daemon's checkout of it.
  assert.equal(fs.existsSync(work.project), false);
  assert.deepEqual(fs.readdirSync(path.join(box.data, 'worktrees')), []);
  const [listed] = (await box.run(['list', '--json'])).json.asks;
  assert.deepEqual([...outcome(listed), listed.files, listed.hidden_values, listed.hidden_in_message, listed.left_out.denied_name], ['completed', true, false, null, 1, 1, 1, 1]);
  const manifest = JSON.parse(fs.readFileSync(listed.manifest_path, 'utf8'));
  assert.deepEqual(manifest.files.map((file) => file.rel), ['src/app.py']);
  assert.equal(manifest.skipped.find((entry) => entry.rel === 'src/.env').reason, 'denied_name');
  // The daemon was never told to approve anything, and never rewrote its settings.
  assert.equal(box.calls('daemon config read-only'), 1);
  assert.equal((await box.run(['check'])).code, 0);
});

test('the same request id never sends twice, and cannot be reused for another question', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const id = '11111111-2222-4333-8444-555555555555';
  const first = (await box.ask({}, ['--request-id', id])).json;
  const again = (await box.ask({}, ['--request-id', id])).json;
  assert.equal(first.state, 'completed');
  assert.deepEqual([again.id, again.work_id, again.advice], [first.id, first.work_id, first.advice]);
  assert.equal(box.calls('work start'), 1);
  const other = await box.run(['ask', 'src', '--project', box.project, '--question', 'another', '--request-id', id, '--json']);
  assert.deepEqual([other.code, other.json.error.code], [4, 'REQUEST_CONFLICT']);
  // An id that was asked for and came out empty is refused, not replaced by a new one.
  const empty = await box.ask({}, ['--request-id', '']);
  assert.deepEqual([empty.code, empty.json.error.code], [2, 'USAGE']);
  assert.equal(box.calls('work start'), 1);
});

test('options that would be dropped are refused instead', async (t) => {
  const box = sandbox(t);
  box.put('one/t.txt', '1\n');
  box.put('two/t.txt', '2\n');
  box.put('three/t.txt', '3\n');
  const repeated = await box.run(['scope', 'one', 'two', 'three', '--project', box.project, '--exclude', 'one', '--exclude', 'two', '--json']);
  assert.deepEqual(repeated.json.files.map((file) => file.rel), ['three/t.txt']);
  for (const args of [['prune', '--dry-run'], ['setup', '--force'], ['list', 'extra'], ['scope', 'one', '--project', box.project, '--project', box.project], ['scope', 'one', '--project', box.project, '--toString', 'x']]) {
    assert.equal((await box.run(args)).code, 2, args.join(' '));
  }
  assert.equal(fs.existsSync(path.join(box.data, 'fake')), false, 'nothing was run before the options were checked');
});

test('a daemon that is not narrowed, or not running, is refused before anything is copied', async (t) => {
  const box = sandbox(t);
  box.seed();
  assert.equal((await box.ask()).code, 3);
  await box.wgpt(['daemon', 'start', '--browser']); // never went through setup
  await box.wgpt(['daemon', 'config', 'read-only', 'off']); // so that a settings file exists
  const wide = await box.ask();
  assert.equal(wide.json.error.code, 'PROFILE_REQUIRED');
  for (const said of ['read-only mode is off', 'multi-agent mode is on', 'default reasoning level is not "pro"', 'automatic Continue is on']) assert.ok(wide.json.error.message.includes(said), said);
  await box.wgpt(['daemon', 'stop']);
  assert.equal((await box.run(['setup'])).code, 0);
  await box.wgpt(['daemon', 'start']); // narrowed, but no browser transport
  assert.equal((await box.ask()).json.error.code, 'BROWSER_REQUIRED');
  assert.equal(box.calls('work start'), 0);
  assert.equal(fs.existsSync(path.join(box.state, 'asks')), false);
});

test('setup narrows the settings file; a daemon that changed since, or approves another folder, is refused', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const file = path.join(box.data, 'config.json');
  const config = JSON.parse(fs.readFileSync(file, 'utf8'));
  assert.deepEqual([config.readOnly, config.fileAccessMode, config.multiAgent.enabled, config.multiAgent.defaultReasoning, config.multiAgent.maxWorkers, config.goal.enabled],
    [true, 'approved-roots', false, 'pro', 2, false]);
  assert.deepEqual([config.ui.autoContinue, config.ui.rotateTurnMinutes, config.compaction.auto], [false, 0, false]);
  assert.deepEqual(config.roots, [{ name: 'wgpt-worktrees', path: path.join(box.data, 'worktrees') }]);
  assert.equal((await box.run(['check'])).code, 0);
  assert.equal((await box.run(['setup'])).code, 4, 'setup refuses a running daemon');
  // The file is edited under the running daemon: what is on disk no longer speaks for it.
  fs.writeFileSync(file, JSON.stringify(config));
  fs.utimesSync(file, new Date(Date.now() + 5000), new Date(Date.now() + 5000));
  const stale = await box.ask();
  assert.equal(stale.json.error.code, 'PROFILE_REQUIRED');
  assert.ok(stale.json.error.message.includes('changed after the daemon started'));
  assert.equal(box.calls('work start'), 0);
  // A folder approved under the worktree area's name is still somebody's folder.
  await box.wgpt(['daemon', 'stop']);
  fs.writeFileSync(file, JSON.stringify({ ...config, roots: [{ name: 'wgpt-worktrees', path: box.project }] }));
  assert.equal((await box.run(['setup'])).code, 4);
  await box.wgpt(['daemon', 'start', '--browser']);
  assert.equal((await box.run(['check'])).code, 4);
  // An unknown level is refused before it can make the daemon discard its settings.
  assert.equal((await box.run(['setup'], { WEB_PRO_REASONING: 'turbo' })).code, 2);
});

test('a daemon that starts work at another level than its settings say is caught on the work', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const mismatch = (await box.ask({ FAKE_WGPT_REASONING: 'high' })).json;
  assert.deepEqual(outcome(mismatch), ['failed', 'unknown', true, 'PROFILE_REQUIRED']);
  assert.equal(box.works()[0].status, 'cancelled');
});

test('a work the daemon blocks before any page took it is cancelled, and its message is reported as still waiting', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const result = await box.ask({ FAKE_WGPT_SCENARIO: 'blocked' });
  assert.equal(result.code, 4);
  assert.deepEqual(outcome(result.json), ['failed', 'unknown', true, 'DELIVERY_FAILED']);
  assert.ok(result.json.failure.detail.includes('PRIME_LAUNCH_FAILED'));
  assert.ok(result.json.delivery.includes('prune'));
  const [work] = box.works();
  assert.equal(work.status, 'cancelled');
  assert.equal(fs.existsSync(work.project), false);
});

test('no page in time: the message left waiting blocks the next ask until prune withdraws it', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // The daemon does not withdraw a cancelled work's message: "nothing was sent" would be a
  // promise about a page that has not connected yet.
  const never = (await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--deliver-timeout', '1'])).json;
  assert.deepEqual(outcome(never), ['timed_out', 'unknown', true, 'DELIVERY_TIMEOUT']);
  const blocked = await box.ask();
  assert.deepEqual([blocked.code, blocked.json.error.code], [4, 'MESSAGE_WAITING']);
  assert.equal(box.calls('work start'), 1);
  await box.restartThroughPrune();
  assert.deepEqual(outcome((await box.run(['status', never.id, '--json'])).json), ['timed_out', false, false, 'DELIVERY_TIMEOUT']);
  // A page was authorised to send and never confirmed: possibly sent, and it stays that way
  // however often the daemon is pruned.
  const maybe = (await box.ask({ FAKE_WGPT_SCENARIO: 'authorized' }, ['--deliver-timeout', '1'])).json;
  assert.deepEqual(outcome(maybe), ['timed_out', 'unknown', false, 'DELIVERY_TIMEOUT']);
  await box.restartThroughPrune();
  await box.restartThroughPrune();
  assert.deepEqual(outcome((await box.run(['status', maybe.id, '--json'])).json), ['timed_out', 'unknown', false, 'DELIVERY_TIMEOUT']);
  // Only the possibly-sent ask counts toward the ceiling; the withdrawn one does not.
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '2' })).code, 0);
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '2' })).json.error.code, 'RATE_LIMITED');
});

test('an answer that never comes times out; checkpoints without the whole advice are failures', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const silent = (await box.ask({ FAKE_WGPT_SCENARIO: 'partial' }, ['--answer-timeout', '1'])).json;
  assert.deepEqual([...outcome(silent), silent.conversation_id], ['timed_out', true, false, 'ANSWER_TIMEOUT', 'c-fake']);
  assert.equal(fs.readFileSync(silent.partial_advice_path, 'utf8'), 'HALF AN ANSWER\n');
  const empty = await box.ask({ FAKE_WGPT_SCENARIO: 'empty' });
  assert.deepEqual([empty.code, ...outcome(empty.json), empty.json.advice], [4, 'failed', true, false, 'NO_ADVICE', null]);
  const cut = await box.ask({ FAKE_WGPT_SCENARIO: 'truncated' });
  assert.deepEqual([cut.code, ...outcome(cut.json)], [4, 'failed', true, false, 'ADVICE_TRUNCATED']);
  // A completed ask whose saved advice is gone does not exit 0.
  const good = (await box.ask()).json;
  fs.rmSync(good.advice_path);
  const gone = await box.run(['wait', good.id, '--json']);
  assert.deepEqual([gone.code, gone.json.failure.code, gone.json.advice], [4, 'ADVICE_MISSING', null]);
});

test('the daemon recovering a silent chat ends the consultation before it sends anything more', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // The page was reloaded; the continuation message is due in an hour, then in five seconds.
  const reloaded = (await box.ask({ FAKE_WGPT_SCENARIO: 'reloaded' }, ['--answer-timeout', '20'])).json;
  assert.deepEqual(outcome(reloaded), ['failed', true, false, 'TURN_FAILED']);
  assert.ok(reloaded.failure.detail.includes('was about to send a continuation'));
  assert.ok(box.works()[0].polls >= 4, 'it kept waiting while the continuation was far off');
  // Found only after the daemon had already gone on: said as it is.
  const continuing = (await box.ask({ FAKE_WGPT_SCENARIO: 'continuing' }, ['--answer-timeout', '20'])).json;
  assert.deepEqual(outcome(continuing), ['failed', true, false, 'TURN_FAILED']);
  assert.ok(continuing.failure.detail.includes('may have sent a continuation'));
  assert.deepEqual(box.works().map((work) => work.status), ['cancelled', 'cancelled']);
});

test('one consultation at a time; a cancelled message a page sends later is recorded as sent, when it was sent', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const open = await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--no-wait']);
  assert.deepEqual([open.code, open.json.state], [0, 'queued']);
  assert.equal((await box.ask({ FAKE_WGPT_SCENARIO: 'none' })).json.error.code, 'BUSY');
  const cancelled = (await box.run(['cancel', open.json.id, '--json'], { FAKE_WGPT_SCENARIO: 'none' })).json;
  assert.deepEqual(outcome(cancelled), ['cancelled', 'unknown', true, 'CANCELLED']);
  assert.equal((await box.ask()).json.error.code, 'MESSAGE_WAITING');
  // More than a day later a page connects and sends the cancelled work's message.
  box.setRecord(open.json.id, (record) => ({ ...record, created_at: Date.now() - 25 * 3600 * 1000 }));
  box.setQueue(box.queue().map((row) => ({ ...row, state: 'sent', deliveredAt: Date.now(), messageId: 'late' })));
  const late = (await box.run(['status', open.json.id, '--json'])).json;
  assert.deepEqual(outcome(late), ['cancelled', true, false, 'CANCELLED']);
  assert.ok(late.delivery.includes('was sent'));
  // It counts toward today's ceiling, by when it was sent and not by when it was written.
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'RATE_LIMITED');
  assert.equal((await box.ask()).code, 0);
});

test('a start whose answer was lost is found again, never closed as unsent', async (t) => {
  const box = sandbox(t);
  box.seed();
  // The state folder is reached through a link: the daemon reports real paths.
  const link = path.join(box.root, 'state-link');
  fs.mkdirSync(box.state);
  fs.symlinkSync(box.state, link);
  const env = { WEB_PRO_STATE_DIR: link };
  assert.equal((await box.run(['setup'], env)).code, 0);
  await box.wgpt(['daemon', 'start', '--browser']);
  const lost = await box.ask({ ...env, FAKE_WGPT_SCENARIO: 'lost-start' }, ['--no-wait']);
  assert.deepEqual([lost.code, lost.json.state, typeof lost.json.work_id], [0, 'queued', 'string']);
  assert.equal((await box.ask({ ...env, FAKE_WGPT_SCENARIO: 'none' })).json.error.code, 'BUSY');
  const done = await box.run(['wait', lost.json.id, '--json'], env);
  assert.deepEqual([done.code, done.json.state], [0, 'completed']);
  assert.equal(box.calls('work start'), 1);
  // The same loss, then `cancel`: the work the daemon holds is cancelled, not forgotten.
  const second = (await box.ask({ ...env, FAKE_WGPT_SCENARIO: 'lost-start' }, ['--no-wait'])).json;
  box.setRecord(second.id, (record) => ({ ...record, state: 'preparing', start: 'pending', work_id: undefined }));
  const cancelled = (await box.run(['cancel', second.id, '--json'], { ...env, FAKE_WGPT_SCENARIO: 'none' })).json;
  assert.deepEqual(outcome(cancelled), ['cancelled', 'unknown', true, 'CANCELLED']);
  assert.equal(box.works().find((work) => work.work_id === cancelled.work_id).status, 'cancelled');
});

test('an ask the daemon never had, or refused, ends as not sent', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const refused = await box.ask({ FAKE_WGPT_SCENARIO: 'refuse-start' });
  assert.deepEqual([refused.code, ...outcome(refused.json)], [4, 'failed', false, false, 'START_REFUSED']);
  const id = '77777777-2222-4333-8444-555555555555';
  fs.mkdirSync(path.join(box.state, 'asks', id));
  const interrupted = { ...box.record(refused.json.id), id, state: 'preparing', start: 'pending', failure: null };
  // A start that went out a moment ago may still be on its way to the daemon: not yet decided.
  fs.writeFileSync(path.join(box.state, 'asks', id, 'ask.json'), JSON.stringify({ ...interrupted, start_at: Date.now() }));
  assert.deepEqual(outcome((await box.run(['status', id, '--json'])).json), ['preparing', false, false, null]);
  assert.equal((await box.run(['cancel', id, '--json'])).json.error.code, 'CANCEL_UNCONFIRMED');
  // Long enough ago, the daemon listing no such work means it never arrived.
  fs.writeFileSync(path.join(box.state, 'asks', id, 'ask.json'), JSON.stringify({ ...interrupted, start_at: Date.now() - 10 * 60 * 1000 }));
  assert.deepEqual(outcome((await box.run(['status', id, '--json'])).json), ['failed', false, false, 'INTERRUPTED']);
});

test("a work somebody else starts under the id of a refused ask is theirs: not reported, not pruned", async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const refused = await box.ask({ FAKE_WGPT_SCENARIO: 'refuse-start' });
  assert.deepEqual([refused.code, ...outcome(refused.json), box.record(refused.json.id).start], [4, 'failed', false, false, 'START_REFUSED', 'refused']);
  const theirs = await box.stranger(refused.json.id);
  assert.equal(theirs.state, 'queued');
  // The daemon said no to this ask: the row under its id is not its message, waiting or sent.
  assert.deepEqual(outcome((await box.once(['status', refused.json.id, '--json'])).json), ['failed', false, false, 'START_REFUSED']);
  assert.equal((await box.ask()).json.error.code, 'DAEMON_BUSY');
  box.setQueue(box.queue().map((row) => ({ ...row, state: 'sent', deliveredAt: Date.now(), messageId: 'theirs' })));
  assert.deepEqual(outcome((await box.once(['status', refused.json.id, '--json'])).json), ['failed', false, false, 'START_REFUSED']);
  const pruned = await box.restartThroughPrune();
  assert.ok(pruned.stdout.includes(' 0 queued message(s)'), pruned.stdout);
  assert.deepEqual(box.queue().map((row) => [row.id, row.text]), [[refused.json.id, theirs.text]]);
  assert.deepEqual(outcome((await box.once(['status', refused.json.id, '--json'])).json), ['failed', false, false, 'START_REFUSED']);
});

test('an ask killed while its copy was being made is ended by the next command, and claims nothing', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const id = crypto.randomUUID();
  const args = ['ask', 'src', '--project', box.project, '--question', 'Q', '--request-id', id, '--json'];
  // The command dies after the files were copied and before the message was written.
  const dies = box.preload('die-at-message.cjs', "const files = require('node:fs').promises; const write = files.writeFile;\nfiles.writeFile = function (file, ...rest) { if (String(file).endsWith('message.md')) process.kill(process.pid, 'SIGKILL'); return write.call(this, file, ...rest); };");
  const killed = await box.once(args, dies);
  assert.notEqual(killed.code, 5);
  const left = box.record(id);
  assert.deepEqual([left.state, left.start, left.digest, left.approval], ['preparing', 'never', undefined, undefined]);
  assert.equal(fs.existsSync(path.join(box.state, 'asks', id, 'copy')), true);
  assert.equal(box.calls('work start'), 0);
  // Somebody else's work under that id, and its message sent: none of it is this ask's.
  await box.stranger(id);
  box.setQueue(box.queue().map((row) => ({ ...row, state: 'sent', deliveredAt: Date.now(), messageId: 'theirs' })));
  const status = (await box.once(['status', id, '--json'])).json;
  assert.deepEqual(outcome(status), ['failed', false, false, 'INTERRUPTED']);
  assert.equal(fs.existsSync(path.join(box.state, 'asks', id, 'copy')), false, 'what it left is removed');
  assert.deepEqual(outcome((await box.once(['cancel', id, '--json'])).json), ['failed', false, false, 'INTERRUPTED']);
  // It is over: it does not hold the next ask back as an open one would (what does is the
  // other work's checkout, which the model could read), and prune leaves the other work's
  // row where it is.
  assert.equal((await box.ask()).json.error.code, 'WORKTREE_LEFT');
  await box.restartThroughPrune();
  assert.equal(box.queue().filter((row) => row.id === id).length, 1);
  // The same on a daemon nobody else uses: the next ask simply goes on, and prune finds the
  // remains of one that nothing looked at before.
  const clean = sandbox(t);
  clean.seed();
  await clean.ready();
  assert.notEqual((await clean.once(['ask', 'src', '--project', clean.project, '--question', 'Q', '--request-id', id, '--json'], dies)).code, 5);
  assert.equal((await clean.ask()).code, 0);
  assert.equal(clean.record(id).state, 'failed');
  const other = crypto.randomUUID();
  assert.notEqual((await clean.once(['ask', 'src', '--project', clean.project, '--question', 'Q', '--request-id', other, '--json'], dies)).code, 5);
  // A prune that cannot read the queue says nothing was removed, and nothing was: it has not
  // looked at the records yet.
  await clean.wgpt(['daemon', 'stop']);
  const queueFile = path.join(clean.data, 'state', 'session-input.json');
  const queue = fs.readFileSync(queueFile, 'utf8');
  fs.writeFileSync(queueFile, '{ not json');
  const refused = await clean.once(['prune']);
  assert.ok(refused.code === 4 && refused.stderr.includes('QUEUE_UNREADABLE'), refused.stderr);
  assert.deepEqual([clean.record(other).state, fs.existsSync(path.join(clean.state, 'asks', other, 'copy'))], ['preparing', true]);
  fs.writeFileSync(queueFile, queue);
  await clean.wgpt(['daemon', 'start', '--browser']);
  await clean.restartThroughPrune();
  assert.deepEqual([clean.record(other).state, clean.record(other).failure.code, fs.existsSync(path.join(clean.state, 'asks', other, 'copy'))], ['failed', 'INTERRUPTED', false]);
});

test('a start that was never answered ends the ask, and a message that shows later is still its own', async (t) => {
  const prepare = async (box) => {
    box.seed();
    await box.ready();
    const id = crypto.randomUUID();
    const shown = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q', '--request-id', id, '--json']);
    assert.equal((await box.once(['approve', id, '--digest', shown.json.digest, '--by', 'lead'])).code, 0);
    // What the hand-over writes before it calls the daemon; the call never came back, and
    // the daemon shows no work for it.
    const instance = JSON.parse(fs.readFileSync(path.join(box.data, 'fake', 'running.json'), 'utf8')).instance_id;
    box.setRecord(id, (record) => ({ ...record, state: 'preparing', start: 'pending', start_at: Date.now() - 200000, instance }));
    const ended = (await box.once(['status', id, '--json'])).json;
    assert.deepEqual([...outcome(ended), box.record(id).start], ['failed', false, false, 'INTERRUPTED', 'unanswered']);
    return { id, message: fs.readFileSync(path.join(box.state, 'asks', id, 'message.md'), 'utf8') };
  };
  // Somebody else's work under that id is not the late arrival of this ask, even with the
  // very same message: it was started on another project.
  let box = sandbox(t);
  const first = await prepare(box);
  const theirs = await box.stranger(first.id, first.message);
  assert.ok(theirs.text.startsWith(`${first.message}\n`));
  assert.deepEqual(outcome((await box.once(['status', first.id, '--json'])).json), ['failed', false, false, 'INTERRUPTED']);
  assert.equal((await box.ask()).json.error.code, 'DAEMON_BUSY');
  await box.restartThroughPrune();
  assert.deepEqual(box.queue().map((row) => row.text), [theirs.text]);
  assert.equal(box.works()[0].status, 'starting', 'and their work is left running');
  // The daemon had taken it after all, in the moment before the copy was removed: a work on
  // this ask's copy, and its message in the queue as the daemon writes it.
  const late = async (box, ask) => {
    const copy = path.join(box.state, 'asks', ask.id, 'copy');
    fs.mkdirSync(path.join(copy, '.git'), { recursive: true });
    fs.writeFileSync(path.join(copy, '_ADVISOR_FILES.md'), '# Files available for this consultation\n');
    await box.wgpt(['work', 'start', '--project', copy, '--goal', ask.message, '--title', 'late', '--max-workers', '1', '--request-id', ask.id], { FAKE_WGPT_SCENARIO: 'none' });
    fs.rmSync(copy, { recursive: true });
    return box.works().find((work) => work.request_id === ask.id).work_id;
  };
  // The daemon holds work for an ask that was given up. This script does not manage that
  // work: the ask stays given up, and nothing here takes it up again or cancels the work.
  // Its message is read as the ask's own, and the record says which work it is. (The record
  // is read as an earlier version left it, too: `never`, with the time of the call.)
  const noPage = { FAKE_WGPT_SCENARIO: 'none' };
  box = sandbox(t);
  const second = await prepare(box);
  box.setRecord(second.id, (record) => ({ ...record, start: 'never' }));
  const work = await late(box, second);
  const seen = (await box.once(['status', second.id, '--json'], noPage)).json;
  assert.deepEqual([...outcome(seen), seen.work_id, seen.late_work_id], ['failed', 'unknown', true, 'INTERRUPTED', null, work]);
  assert.ok(seen.delivery.includes(`wgpt work cancel ${work}`), seen.delivery);
  for (const command of ['cancel', 'wait']) assert.deepEqual(outcome((await box.once([command, second.id, '--json'], noPage)).json), ['failed', 'unknown', true, 'INTERRUPTED']);
  const waits = await box.ask(noPage);
  assert.ok(waits.json.error.code === 'MESSAGE_WAITING' && waits.json.error.message.includes(`wgpt work cancel ${work} --data-dir ${box.data}`), waits.stdout);
  assert.deepEqual([box.works()[0].status, box.calls('work cancel')], ['starting', 0], 'no command of this script cancels it');
  // Pruned while the daemon still holds the work: the message is taken out, the ask and the
  // work are named, and the next ask is refused for the work that is still running.
  const pruned = await box.restartThroughPrune();
  assert.ok(pruned.stdout.includes(' 1 queued message(s)') && pruned.stdout.includes(`ask ${second.id}  work ${work}`), pruned.stdout);
  assert.deepEqual([box.queue(), fs.existsSync(path.join(box.data, 'worktrees', work))], [[], true]);
  const running = await box.ask(noPage);
  assert.ok(['WORKTREE_LEFT', 'DAEMON_BUSY'].includes(running.json.error.code) && running.json.error.message.includes(work), running.stdout);
  // The person cancels the work and removes its folders with the daemon stopped; then all
  // is as after any other ask.
  await box.wgpt(['work', 'cancel', work], noPage);
  await box.wgpt(['daemon', 'stop']);
  fs.rmSync(path.join(box.data, 'worktrees', work), { recursive: true });
  await box.wgpt(['daemon', 'start', '--browser']);
  assert.deepEqual(outcome((await box.once(['status', second.id, '--json'])).json), ['failed', false, false, 'INTERRUPTED']);
  assert.equal((await box.ask()).code, 0);
  // A page sends the late message, and `prune` is the first to see it: the record says it
  // was sent, with the receipt's own time, and which work it is, before the row is taken out.
  box = sandbox(t);
  const third = await prepare(box);
  const alive = await late(box, third);
  const at = Date.now() - 5000;
  box.setQueue(box.queue().map((row) => ({ ...row, state: 'sent', deliveredAt: at, messageId: 'm-late', sendAuthorizedAt: 2 })));
  const firstSeen = await box.restartThroughPrune();
  assert.ok(firstSeen.stdout.includes(' 1 queued message(s)') && firstSeen.stdout.includes(`ask ${third.id}  work ${alive}`), firstSeen.stdout);
  const sent = (await box.once(['status', third.id, '--json'], noPage)).json;
  assert.deepEqual([...outcome(sent), sent.late_work_id, box.record(third.id).sent_at, box.queue().length], ['failed', true, false, 'INTERRUPTED', alive, at, 0]);
  const busy = await box.ask(noPage);
  assert.ok(['WORKTREE_LEFT', 'DAEMON_BUSY'].includes(busy.json.error.code) && busy.json.error.message.includes(`wgpt work cancel ${alive}`), busy.stdout);
  // The person cancels the work, and the daemon reports that to the work's chat: a message
  // of the daemon's own in the chat of this ask, which is counted and stops nothing.
  await box.wgpt(['work', 'cancel', alive], { FAKE_WGPT_SCENARIO: 'report' });
  await box.wgpt(['daemon', 'stop']);
  fs.rmSync(path.join(box.data, 'worktrees', alive), { recursive: true });
  await box.wgpt(['daemon', 'start', '--browser']);
  assert.equal((await box.once(['status', third.id, '--json'], noPage)).json.daemon_messages.queued, 1);
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'RATE_LIMITED', 'it counts as a message sent today, and nothing else stands in the way');
  assert.equal(box.calls('work start'), 1, 'and nothing was started a second time');
});

test('the time of a sent message is the time on its receipt, whenever the receipt is first seen', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const noPage = { FAKE_WGPT_SCENARIO: 'none' };
  const open = (await box.ask(noPage, ['--no-wait'])).json;
  // The work shows a chat before the page's receipt is in the queue: sent, as of this look.
  const works = path.join(box.data, 'fake', 'works.json');
  const all = JSON.parse(fs.readFileSync(works, 'utf8'));
  fs.writeFileSync(works, JSON.stringify({ ...all, [open.work_id]: { ...all[open.work_id], status: 'running', conversation_id: 'c-bound' } }));
  box.setQueue(box.queue().map((row) => ({ ...row, state: 'browser', owner: 'page-1', sendAuthorizedAt: Date.now() - 60000 })));
  const before = Date.now();
  assert.equal((await box.once(['status', open.id, '--json'], noPage)).json.sent, true);
  assert.ok(box.record(open.id).sent_at >= before, 'not the time the page was allowed to send');
  // The receipt comes later, and carries the time the message was sent.
  const receipt = Date.now() + 30000;
  box.setQueue(box.queue().map((row) => ({ ...row, state: 'sent', deliveredAt: receipt, messageId: 'm1' })));
  await box.once(['status', open.id, '--json'], noPage);
  assert.equal(box.record(open.id).sent_at, receipt);
  // And it stays that, through the end of the ask and a prune.
  await box.once(['cancel', open.id, '--json'], noPage);
  await box.restartThroughPrune();
  assert.equal(box.record(open.id).sent_at, receipt);
});

test('a cancel killed while it removed the copy leaves an ask that is over, not an approved copy that can be written', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const id = crypto.randomUUID();
  const args = ['ask', 'src', '--project', box.project, '--question', 'Q', '--request-id', id, '--json'];
  const shown = await box.once(args);
  assert.equal((await box.once(['approve', id, '--digest', shown.json.digest, '--by', 'lead'])).code, 0);
  const copy = path.join(box.state, 'asks', id, 'copy');
  // The command dies at the removal of the copy, after it has made it writable for that.
  const dies = box.preload('die-at-removal.cjs', `const files = require('node:fs').promises; const remove = files.rm;\nfiles.rm = function (target, ...rest) { if (String(target) === ${JSON.stringify(copy)}) process.kill(process.pid, 'SIGKILL'); return remove.call(this, target, ...rest); };`);
  await box.once(['cancel', id, '--json'], dies);
  assert.equal(fs.existsSync(copy), true);
  fs.appendFileSync(path.join(copy, 'src', 'app.py'), '# it can be written now\n');
  // The record said the ask was over before the copy was touched: nothing of it is sent.
  assert.deepEqual([box.record(id).state, box.record(id).cleanup_pending], ['cancelled', true]);
  const after = await box.once(args);
  assert.deepEqual([after.code, after.json.state, box.calls('work start')], [4, 'cancelled', 0]);
  assert.equal((await box.once(['approve', id, '--digest', shown.json.digest, '--by', 'lead', '--json'])).json.error.code, 'NOT_WAITING');
  // And what is left of the copy is removed by the next ask.
  assert.equal((await box.ask()).code, 0);
  assert.equal(fs.existsSync(copy), false);
});

test('a row of its own that is in the queue again is read, although the record was pruned', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const noPage = { FAKE_WGPT_SCENARIO: 'none' };
  const open = (await box.ask(noPage, ['--no-wait'])).json;
  assert.deepEqual(outcome((await box.once(['cancel', open.id, '--json'], noPage)).json), ['cancelled', 'unknown', true, 'CANCELLED']);
  const row = box.queue()[0];
  await box.restartThroughPrune();
  assert.deepEqual([box.queue(), box.record(open.id).pruned, box.record(open.id).sent], [[], true, false]);
  // The daemon puts the message back (it does for a work it still holds), and a page sends it.
  box.setQueue([{ ...row, state: 'sent', deliveredAt: Date.now(), messageId: 'm-late', sendAuthorizedAt: 2 }]);
  const sent = (await box.once(['status', open.id, '--json'], noPage)).json;
  assert.deepEqual(outcome(sent), ['cancelled', true, false, 'CANCELLED']);
  // And prune writes that down before it removes the row, not after.
  box.setRecord(open.id, (record) => ({ ...record, sent: false, sent_at: undefined }));
  await box.restartThroughPrune();
  assert.deepEqual([box.queue(), box.record(open.id).sent], [[], true]);
});

test('a cancel the daemon does not confirm keeps the ask open and its checkout in place', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const open = (await box.ask({ FAKE_WGPT_SCENARIO: 'cancel-refused' }, ['--no-wait'])).json;
  const refused = await box.run(['cancel', open.id, '--json'], { FAKE_WGPT_SCENARIO: 'cancel-refused' });
  assert.deepEqual([refused.code, refused.json.error.code], [4, 'CANCEL_UNCONFIRMED']);
  assert.ok(['queued', 'sent'].includes(box.record(open.id).state), 'still open');
  assert.equal(fs.existsSync(path.join(box.data, 'worktrees', open.work_id)), true);
  assert.equal((await box.ask({ FAKE_WGPT_SCENARIO: 'cancel-refused' })).json.error.code, 'BUSY');
  // Later the work completes after all; cancelling then collects the advice.
  const done = await box.run(['cancel', open.id, '--json']);
  assert.deepEqual([done.json.state, done.json.advice.startsWith('ADVICE')], ['completed', true]);
});

test('an answer that lands while the ask is being given up on is kept', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const result = await box.ask({ FAKE_WGPT_SCENARIO: 'late-answer' }, ['--answer-timeout', '1']);
  assert.deepEqual([result.code, result.json.state, result.json.advice.startsWith('ADVICE')], [0, 'completed', true]);
});

test('a waiting command does not write an old view of the record over a newer one', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const open = (await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--no-wait'])).json;
  // The waiting command looks once, then sleeps. While it sleeps, another process cancels the
  // ask and learns that a page sent the message after all.
  const waiting = box.run(['wait', open.id, '--json'], { FAKE_WGPT_SCENARIO: 'none', WEB_PRO_POLL_MS: '4000' });
  await new Promise((resolve) => setTimeout(resolve, 600));
  await box.run(['cancel', open.id], { FAKE_WGPT_SCENARIO: 'none' });
  box.setQueue(box.queue().map((row) => ({ ...row, state: 'sent', deliveredAt: Date.now(), messageId: 'late' })));
  assert.deepEqual(outcome((await box.run(['status', open.id, '--json'])).json), ['cancelled', true, false, 'CANCELLED']);
  const waited = await waiting;
  assert.deepEqual(outcome(waited.json), ['cancelled', true, false, 'CANCELLED']);
  assert.deepEqual([box.record(open.id).state, box.record(open.id).sent], ['cancelled', true]);
});

test('prune removes what ended asks left in the daemon, and only that', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const done = (await box.ask()).json;
  const session = path.join(box.data, 'sessions', done.id);
  const other = path.join(box.data, 'sessions', 'someone-else');
  fs.mkdirSync(other);
  // Another message in the consultation's own session, and one in another session.
  box.setQueue([...box.queue(), { id: 'draft', sessionId: done.id, state: 'cancelled' }, { id: 'x', sessionId: 'someone-else', state: 'sent', deliveredAt: 1 }]);
  assert.equal((await box.run(['prune'])).code, 4, 'prune refuses a running daemon');
  // A daemon that holds the folder and does not answer its status call is not a stopped daemon.
  assert.equal((await box.run(['prune'], { FAKE_WGPT_STATUS: 'unanswered' })).code, 4);
  assert.equal(fs.existsSync(session), true);
  await box.wgpt(['daemon', 'stop']);
  assert.equal((await box.run(['prune'])).code, 0);
  assert.deepEqual(box.queue().map((row) => row.id), ['draft', 'x']);
  assert.equal(fs.existsSync(session), true, 'the session still has a message of its own in the queue');
  assert.equal(fs.existsSync(other), true);
  assert.equal(fs.existsSync(path.join(box.data, 'daemon.lock')), false, 'the claim on the data folder is released');
});

test('prune changes nothing when the queue cannot be read or replaced', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const never = (await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--deliver-timeout', '1'])).json;
  await box.wgpt(['daemon', 'stop']);
  const file = path.join(box.data, 'state', 'session-input.json');
  const rows = fs.readFileSync(file, 'utf8');
  fs.writeFileSync(file, '{ not a queue');
  const unreadable = await box.run(['prune']);
  assert.equal(unreadable.code, 4);
  assert.match(unreadable.stderr, /QUEUE_UNREADABLE/);
  assert.equal(fs.existsSync(path.join(box.data, 'sessions', never.id)), true);
  // The queue is readable again, but its replacement cannot be written.
  fs.writeFileSync(file, rows);
  fs.mkdirSync(`${file}.tmp`);
  assert.notEqual((await box.run(['prune'])).code, 0);
  assert.deepEqual([box.record(never.id).sent, box.record(never.id).waiting, box.record(never.id).pruned], ['unknown', true, undefined]);
  // What the queue said was written down before the queue was touched.
  assert.equal(box.record(never.id).prune_evidence.state, 'waiting');
  fs.rmdirSync(`${file}.tmp`);
  await box.wgpt(['daemon', 'start', '--browser']);
  assert.equal((await box.ask()).json.error.code, 'MESSAGE_WAITING');
});

test('records belong to one daemon, and a record that cannot be read stops everything', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const never = (await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--deliver-timeout', '1'])).json;
  // The same records, pointed at another daemon's folder.
  const elsewhere = { WEB_PRO_DATA_DIR: path.join(box.root, 'other-data') };
  for (const args of [['prune'], ['status', never.id], ['ask', 'src', '--project', box.project, '--question', 'Q']]) {
    const result = await box.run(args, elsewhere);
    assert.match(result.stderr, /STATE_MISMATCH|DAEMON_NOT_RUNNING/, args[0]);
    assert.notEqual(result.code, 0);
  }
  assert.deepEqual([box.record(never.id).sent, box.record(never.id).waiting], ['unknown', true]);
  fs.writeFileSync(path.join(box.state, 'asks', never.id, 'ask.json'), '{ damaged');
  await box.wgpt(['daemon', 'stop']);
  assert.match((await box.run(['prune'])).stderr, /STATE_DAMAGED/);
  await box.wgpt(['daemon', 'start', '--browser']);
  assert.equal((await box.ask()).json.error.code, 'STATE_DAMAGED');
  assert.equal(box.calls('work start'), 1);
});

test('checkouts and work this script did not make are a reason not to ask', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  fs.mkdirSync(path.join(box.data, 'worktrees', 'left-by-something-else'));
  assert.equal((await box.ask()).json.error.code, 'WORKTREE_LEFT');
  fs.rmdirSync(path.join(box.data, 'worktrees', 'left-by-something-else'));
  // A work started by hand on the same daemon, still open.
  const mine = path.join(box.root, 'mine');
  fs.mkdirSync(path.join(mine, '.git'), { recursive: true });
  await box.wgpt(['work', 'start', '--project', mine, '--goal', 'by hand', '--request-id', '99999999-2222-4333-8444-555555555555'], { FAKE_WGPT_SCENARIO: 'none' });
  const busy = await box.ask();
  assert.ok(['MESSAGE_WAITING', 'WORKTREE_LEFT', 'DAEMON_BUSY'].includes(busy.json.error.code), busy.json.error.code);
  assert.equal(box.calls('work start'), 1);
});

test('a queue that is nearly full refuses the ask in words', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  fs.mkdirSync(path.join(box.data, 'state'), { recursive: true });
  box.setQueue([{ id: 'old', sessionId: 'old', state: 'sent', deliveredAt: 1, text: 'x'.repeat(900000) }]);
  const result = await box.ask();
  assert.deepEqual([result.code, result.json.error.code], [4, 'OUTBOX_NEARLY_FULL']);
  assert.equal(box.calls('work start'), 0);
});

test('scope is a dry run: it lists, and sends nothing', async (t) => {
  const box = sandbox(t);
  box.seed();
  const result = await box.run(['scope', 'src', 'docs', '--project', box.project, '--exclude', 'docs', '--json'], { WEB_PRO_DATA_DIR: '' });
  assert.equal(result.code, 0, result.stderr);
  assert.deepEqual(result.json.files, [{ rel: 'src/app.py', bytes: Buffer.byteLength(`db_password = "${HIDDEN}"\nprint("hello")\n`), masked: 1 }]);
  assert.deepEqual(result.json.skipped, [{ rel: 'docs', reason: 'excluded' }, { rel: 'src/.env', reason: 'denied_name' }]);
  assert.equal(fs.existsSync(box.state), false);
  // An option that lost its value does not swallow the next one.
  const swallowed = await box.run(['scope', 'src', '--project', box.project, '--exclude', '--secrets', 'skip'], { WEB_PRO_DATA_DIR: '' });
  assert.equal(swallowed.code, 2);
});

test('a refused name on the way to the project is refused like one inside it', async (t) => {
  const box = sandbox(t);
  box.put('.env.d/app/ordinary.txt', 'MOUNT=1\n');
  box.put('api-keys/app/ordinary.txt', 'x\n');
  assert.deepEqual(shown(await scope(box.project, ['.env.d', 'api-keys'])), []);
  for (const inside of ['.env.d/app', 'api-keys/app']) {
    await assert.rejects(scope(path.join(box.project, inside), ['ordinary.txt']), { code: 'SCOPE_INVALID' }, inside);
  }
  // A pattern typed composed excludes a name stored decomposed.
  box.put('caf\u0065\u0301/x.txt', 'x\n');
  box.put('plain/y.txt', 'y\n');
  assert.deepEqual(shown(await scope(box.project, ['caf\u0065\u0301', 'plain'], { exclude: ['caf\u00e9'] })), ['plain/y.txt']);
});

test('the question and the context are masked like a settings file, and refused when that cannot be done', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const question = 'It fails with these settings:\npassword: plainsecret99\nDB_TOKEN = "quoted-secret-1"\nWhy?';
  assert.equal((await box.run(['ask', 'src', '--project', box.project, '--question', question, '--json'])).code, 0);
  const [work] = box.works();
  for (const leaked of ['plainsecret99', 'quoted-secret-1']) assert.ok(!work.goal.includes(leaked), leaked);
  assert.ok(work.goal.includes('It fails with these settings:') && work.goal.includes('Why?'));
  for (const unfinished of ['-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk', 'tokens:\n  - alpha-token\n  - beta-token']) {
    const refused = await box.run(['ask', 'src', '--project', box.project, '--question', 'Q', `--context=${unfinished}`, '--json']);
    assert.deepEqual([refused.code, refused.json.error.code], [4, 'MESSAGE_SECRET']);
  }
  assert.equal(box.calls('work start'), 1);
});

test('what the connector can read besides the copy must be the daemon\'s own, and empty', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // A skill left in the daemon's skills folder is readable by the consulted model.
  fs.mkdirSync(path.join(box.data, 'skills', 'mine'), { recursive: true });
  assert.equal((await box.ask()).json.error.code, 'WORKTREE_LEFT');
  fs.rmSync(path.join(box.data, 'skills'), { recursive: true });
  // The checkout area replaced by a link to somewhere else.
  const elsewhere = path.join(box.root, 'elsewhere');
  fs.mkdirSync(elsewhere);
  fs.rmSync(path.join(box.data, 'worktrees'), { recursive: true });
  fs.symlinkSync(elsewhere, path.join(box.data, 'worktrees'));
  assert.equal((await box.run(['check'])).code, 4);
  assert.equal((await box.ask()).json.error.code, 'PROFILE_REQUIRED');
  await box.wgpt(['daemon', 'stop']);
  assert.equal((await box.run(['setup'])).code, 4);
  assert.equal(box.calls('work start'), 0);
});

test('setup writes settings the daemon will not undo, and touches no daemon it did not start', async (t) => {
  const box = sandbox(t);
  // A daemon is already on the folder, has written no settings file, and does not answer.
  await box.wgpt(['daemon', 'start', '--browser']);
  const busy = await box.run(['setup'], { FAKE_WGPT_STATUS: 'unanswered' });
  assert.equal(busy.code, 4);
  assert.match(busy.stderr, /DAEMON_RUNNING/);
  assert.equal(box.calls('daemon config'), 0);
  assert.equal(box.calls('daemon stop'), 0);
  await box.wgpt(['daemon', 'stop']);
  // "Compaction off at 300,000" is a pair the daemon reads as its own old default and turns on.
  await box.wgpt(['daemon', 'start']);
  await box.wgpt(['daemon', 'config', 'read-only', 'on']);
  await box.wgpt(['daemon', 'stop']);
  const file = path.join(box.data, 'config.json');
  const before = JSON.parse(fs.readFileSync(file, 'utf8'));
  fs.writeFileSync(file, JSON.stringify({ ...before, compaction: { auto: true, autoTokens: 300000 } }));
  assert.equal((await box.run(['setup'])).code, 0);
  assert.deepEqual(JSON.parse(fs.readFileSync(file, 'utf8')).compaction, { auto: false, autoTokens: 400000 });
});

test('one daemon has one state folder, and a record must be whole to count', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const first = (await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json;
  assert.equal(first.state, 'completed');
  // A second state folder would have a ceiling and a "one at a time" of its own.
  const second = await box.ask({ WEB_PRO_MAX_PER_DAY: '1', WEB_PRO_STATE_DIR: path.join(box.root, 'state-2') });
  assert.equal(second.json.error.code, 'STATE_MISMATCH');
  assert.equal((await box.run(['setup'], { WEB_PRO_STATE_DIR: path.join(box.root, 'state-2') })).code, 4, 'setup checks before it changes anything');
  // A record that lost the fields decisions are made on is damage, not an ask that never sent:
  // the time it was sent, which the ceiling counts by, or all of them.
  const whole = box.record(first.id);
  box.setRecord(first.id, ({ sent_at: _, ...rest }) => rest);
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'STATE_DAMAGED');
  box.setRecord(first.id, () => whole);
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'RATE_LIMITED');
  // "Possibly sent" without the time a page was allowed to send it cannot be counted either.
  box.setRecord(first.id, ({ sent_at: _, ...rest }) => ({ ...rest, sent: 'unknown', waiting: false }));
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'STATE_DAMAGED');
  box.setRecord(first.id, () => whole);
  box.setRecord(first.id, (record) => ({ id: record.id, state: record.state }));
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'STATE_DAMAGED');
  assert.equal(box.calls('work start'), 1);
});

test('the lock on the records is taken over from a process that is gone, never from one that is alive', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const lock = path.join(box.state, 'lock');
  const old = new Date(Date.now() - 3600 * 1000);
  fs.writeFileSync(lock, `${process.pid} held-by-the-test-runner`);
  fs.utimesSync(lock, old, old);
  const busy = await box.ask({ WEB_PRO_LOCK_WAIT_MS: '600' });
  assert.equal(busy.json.error.code, 'BUSY');
  assert.equal(fs.readFileSync(lock, 'utf8'), `${process.pid} held-by-the-test-runner`);
  fs.writeFileSync(lock, '2147483646 left-by-a-process-that-is-gone');
  assert.equal((await box.ask()).code, 0);
  assert.equal(fs.existsSync(lock), false);
});

test('an answer from another model, or a saved answer that changed, is not handed over as the advice', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const open = (await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--no-wait'])).json;
  // The work completes, at a level other than the one asked for, before the level was looked at.
  const works = path.join(box.data, 'fake', 'works.json');
  const all = JSON.parse(fs.readFileSync(works, 'utf8'));
  Object.assign(all[open.work_id], { status: 'completed', reasoning: 'high', checkpoint: { summary: 'ANSWER FROM ANOTHER LEVEL', remaining: [], verification: [] } });
  fs.writeFileSync(works, JSON.stringify(all));
  box.setRecord(open.id, (record) => ({ ...record, level_checked: false }));
  const wrong = await box.run(['wait', open.id, '--json']);
  assert.deepEqual([wrong.code, wrong.json.state, wrong.json.failure.code, wrong.json.advice], [4, 'failed', 'PROFILE_REQUIRED', null]);
  // A good answer whose file was cut afterwards.
  box.setQueue([]);
  const good = (await box.ask()).json;
  fs.writeFileSync(good.advice_path, 'A\n');
  const cut = await box.run(['wait', good.id, '--json']);
  assert.deepEqual([cut.code, cut.json.failure.code, cut.json.advice], [4, 'ADVICE_MISSING', null]);
});

test('a receipt in the queue counts as sent before the work shows a chat', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const open = (await box.ask({ FAKE_WGPT_SCENARIO: 'receipt-while-paused' }, ['--no-wait'])).json;
  assert.equal((await box.run(['status', open.id, '--json'], { FAKE_WGPT_SCENARIO: 'receipt-while-paused' })).json.sent, true);
  assert.deepEqual(outcome((await box.run(['cancel', open.id, '--json'], { FAKE_WGPT_SCENARIO: 'none' })).json), ['cancelled', true, false, 'CANCELLED']);
});

test('a lost start is tied to its own work even when another work names the same copy', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const lost = (await box.ask({ FAKE_WGPT_SCENARIO: 'lost-start' }, ['--no-wait'])).json;
  const works = path.join(box.data, 'fake', 'works.json');
  const all = JSON.parse(fs.readFileSync(works, 'utf8'));
  // A continuation of that work: listed first, on the same project folder, in another chat.
  const other = { ...all[lost.work_id], work_id: '00000000-1111-4222-8333-444444444444', request_id: 'other', session_id: 'other', created: 99 };
  fs.writeFileSync(works, JSON.stringify({ ...all, [other.work_id]: other }));
  box.setRecord(lost.id, (record) => ({ ...record, state: 'preparing', start: 'pending', work_id: undefined }));
  const found = (await box.run(['status', lost.id, '--json'], { FAKE_WGPT_SCENARIO: 'none' })).json;
  assert.equal(found.work_id, lost.work_id);
  // With no work to tie the ask to, `cancel` confirms nothing and removes nothing.
  fs.writeFileSync(works, JSON.stringify({}));
  box.setRecord(lost.id, (record) => ({ ...record, state: 'preparing', start: 'pending', work_id: undefined }));
  const unconfirmed = await box.run(['cancel', lost.id, '--json'], { FAKE_WGPT_SCENARIO: 'none' });
  assert.deepEqual([unconfirmed.code, unconfirmed.json.error.code], [4, 'CANCEL_UNCONFIRMED']);
  assert.equal(fs.existsSync(path.join(box.state, 'asks', lost.id, 'copy')), true);
});

test('prune removes only the opening messages of its own asks, and keeps what it knew when it is interrupted', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const never = (await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--deliver-timeout', '1'])).json;
  // A follow-up to that work's chat (an instruction, or the daemon's own continuation), and a
  // new chat somebody else queued.
  box.setQueue([...box.queue(), { id: `${never.work_id}:prime:0:continue`, sessionId: never.id, workInput: { workId: never.work_id }, state: 'queued' },
    { id: 'somebody-elses-opening', sessionId: 'elsewhere', opening: true, state: 'queued' }]);
  await box.restartThroughPrune();
  assert.deepEqual(box.queue().map((row) => row.id), [`${never.work_id}:prime:0:continue`, 'somebody-elses-opening']);
  const foreign = await box.ask();
  assert.equal(foreign.json.error.code, 'DAEMON_BUSY');
  assert.ok(foreign.json.error.message.includes('somebody-elses-opening'));
  // The follow-up alone can only go into the old chat: it is counted, and does not block.
  box.setQueue(box.queue().slice(0, 1));
  assert.deepEqual((await box.run(['status', never.id, '--json'])).json.daemon_messages, { sent: 0, queued: 1, unconfirmed: 0, current: true });
  assert.equal((await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--no-wait'])).code, 0);
  await box.run(['cancel', box.works()[1].request_id], { FAKE_WGPT_SCENARIO: 'none' });
  box.setQueue([{}]);
  await box.wgpt(['daemon', 'stop']);
  assert.match((await box.run(['prune'])).stderr, /QUEUE_UNREADABLE/);
  // A prune that removed the rows and then died: what it had read about them is still on record.
  box.setQueue([]);
  box.setRecord(never.id, (record) => ({ ...record, sent: 'unknown', waiting: true, pruned: undefined, prune_evidence: { state: 'sent', at: Date.now() } }));
  assert.equal((await box.run(['prune'])).code, 0);
  assert.deepEqual([box.record(never.id).sent, box.record(never.id).pruned], [true, true]);
});

test('values that would have slipped past a pattern are hidden whole, or the file is left out', () => {
  const hidden = {
    'app.properties': 'password = #NotAComment42\n', // `#` starts a value here
    'settings.properties': 'password = *StarValue42\n',
    'client.js': `const token = "${'x'.repeat(600)}LongTail42";\n`, // no limit on a value's length
    'line.sh': 'export DB_PASSWORD=abc\\ EscapedTail42\n', // an escaped space is part of the value
    'run.sh': 'mysql --password abc\\ FlagTail42 -h db\n',
    'fmt.py': 'password = f"pre{x}Formatted42"\n'
  };
  for (const [file, source] of Object.entries(hidden)) {
    const { text, masked, unbounded } = maskText(source, file);
    assert.deepEqual([masked, unbounded, /42/.test(text)], [1, false, false], `${file}: ${text}`);
  }
  // A string that runs over several lines cannot be cut out here; the file is not shown.
  for (const source of ['api_key = """\nMultiline42\n"""\n', 'const token = `first\nsecond42`;\n', 'password = "never closed\n', 'export DB_PASSWORD=abc\\\n  Continued42\n']) {
    assert.equal(maskText(source, 'normal.py').unbounded, true, source);
  }
  // A URL whose user is empty, and an XML value in a CDATA section.
  assert.equal(maskText('url = redis://:OnlyPass42@cache:6379/0\n', 'app.conf').text, `url = redis://:${HIDDEN}@cache:6379/0\n`);
  assert.equal(maskText('<c><password><![CDATA[Cdata42]]></password></c>\n', 'app.xml').text, `<c><password>${HIDDEN}</password></c>\n`);
  assert.equal(maskText('<password>\n  Multi42\n</password>\n', 'app.xml').unbounded, true);
});

test('the same request for another model is another request', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const id = '22222222-2222-4333-8444-555555555555';
  assert.equal((await box.ask({}, ['--request-id', id])).json.reasoning, 'pro');
  // Same files, same question, same id, another level wanted: not a replay of the first.
  const other = await box.ask({ WEB_PRO_REASONING: 'high' }, ['--request-id', id]);
  assert.deepEqual([other.code, other.json.error.code], [4, 'REQUEST_CONFLICT']);
  assert.equal(box.calls('work start'), 1);
});

test('a daemon that stopped being narrow while the copy waited for approval is not handed the question', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // Narrow when the copy was made; read-only mode is turned off before the hand-over.
  const result = await box.ask({ FAKE_WGPT_WIDEN_AFTER: '1' });
  assert.deepEqual([result.code, result.json.error.code], [4, 'PROFILE_REQUIRED']);
  assert.equal(box.calls('work start'), 0);
  // The approved copy still waits, unsent: once the daemon is narrow again it can go.
  assert.deepEqual(box.waiting().map((entry) => [entry.sent, entry.start, Boolean(entry.approval)]), [[false, 'never', true]]);
});

test('a daemon restarted during the hand-over leaves the message recorded as possibly sent', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // The daemon that answered the last look before the start is not the one that answers after.
  const result = await box.ask({ FAKE_WGPT_RESTART_AFTER: '1' });
  assert.deepEqual([result.code, ...outcome(result.json)], [4, 'failed', 'unknown', true, 'PROFILE_REQUIRED']);
  assert.ok(result.json.failure.detail.includes('restarted'));
  assert.equal(box.calls('work start'), 1);
});

test("a claim on the data folder left by a dead daemon is replaced only under the daemon's own guard", async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  assert.equal((await box.ask()).code, 0);
  await box.wgpt(['daemon', 'stop']);
  const claim = path.join(box.data, 'daemon.lock');
  const dead = `${JSON.stringify({ pid: 2147483646, instance_id: 'gone', kind: 'daemon', started_at: 'x' })}\n`;
  // Somebody else is already recovering that claim, or died doing so: hands off.
  fs.writeFileSync(claim, dead);
  fs.writeFileSync(`${claim}.reclaim`, '');
  const guarded = await box.run(['prune']);
  assert.equal(guarded.code, 4);
  assert.match(guarded.stderr, /DAEMON_RUNNING/);
  assert.deepEqual([fs.readFileSync(claim, 'utf8'), fs.existsSync(`${claim}.reclaim`), box.queue().length], [dead, true, 1]);
  // Without the guard the dead claim is replaced, and given back afterwards.
  fs.rmSync(`${claim}.reclaim`);
  assert.equal((await box.run(['prune'])).code, 0);
  assert.deepEqual([fs.existsSync(claim), fs.existsSync(`${claim}.reclaim`), box.queue().length], [false, false, 0]);
});

test('test output in a context is not taken for passwords', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const context = 'PASS: test_queue_retries\nPass: 12, Fail: 3\ntokens: 4096\npass: ContextPass42\nPASS: ShoutedPass42\nPASS: Slash/Pass42\nthe config has\npass = AssignedPass42\nINFO: password = LabelledPass42\nERROR: password: ColonPass42\nINFO: password = "QuotedPass42"\nAuthorization: ApiKey HeaderPass42';
  const result = await box.run(['ask', 'src', '--project', box.project, '--question', 'With pass = QuestionPass42 it fails; the log says WARN: password = LoggedPass42', '--context', context, '--json']);
  assert.equal(result.code, 0);
  const { goal } = box.works()[0];
  for (const kept of ['PASS: test_queue_retries', 'Pass: 12, Fail: 3', 'tokens: 4096']) assert.ok(goal.includes(kept), kept);
  // Only what test runners print is let through: a `pass` setting is still a password.
  for (const leaked of ['ContextPass42', 'ShoutedPass42', 'Slash/Pass42', 'AssignedPass42', 'LabelledPass42', 'ColonPass42', 'QuotedPass42', 'HeaderPass42', 'QuestionPass42', 'LoggedPass42']) assert.ok(!goal.includes(leaked) && !result.json.question_preview.includes(leaked), leaked);
});

test('a work cancelled before its message showed in the queue is not called unsent', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const open = (await box.ask({ FAKE_WGPT_SCENARIO: 'slow-queue' }, ['--no-wait'])).json;
  const cancelled = (await box.run(['cancel', open.id, '--json'], { FAKE_WGPT_SCENARIO: 'slow-queue' })).json;
  assert.deepEqual(outcome(cancelled), ['cancelled', 'unknown', true, 'CANCELLED']);
  assert.ok(cancelled.delivery.includes('may still put its message in the queue'));
  // Nothing is in the queue, and still no new question goes beside one that may yet appear.
  assert.equal(fs.existsSync(path.join(box.data, 'state', 'session-input.json')), false);
  assert.equal((await box.ask()).json.error.code, 'MESSAGE_WAITING');
  assert.deepEqual(outcome((await box.run(['status', open.id, '--json'])).json), ['cancelled', 'unknown', true, 'CANCELLED']);
  // With the daemon stopped nothing can queue it any more.
  await box.restartThroughPrune();
  assert.deepEqual(outcome((await box.run(['status', open.id, '--json'])).json), ['cancelled', false, false, 'CANCELLED']);
  assert.equal((await box.ask()).code, 0);
  // The message shows after all, and the first to see it is an ask that is refused for it:
  // that it was seen is written down all the same. When the page then fails before it was
  // allowed to send, the message has come and gone, and is known not to have been sent.
  const late = (await box.ask({ FAKE_WGPT_SCENARIO: 'slow-queue' }, ['--no-wait'])).json;
  await box.run(['cancel', late.id, '--json'], { FAKE_WGPT_SCENARIO: 'slow-queue' });
  const row = { id: late.id, sessionId: late.id, text: 'Q', workInput: { workId: late.work_id }, opening: true, requiresAuthorization: true };
  box.setQueue([...box.queue(), { ...row, state: 'queued' }]);
  assert.equal((await box.ask()).json.error.code, 'MESSAGE_WAITING');
  assert.equal(box.record(late.id).row_seen, true);
  box.setQueue(box.queue().map((entry) => (entry.id === late.id ? { ...row, state: 'failed', error: 'the page failed before Send' } : entry)));
  assert.deepEqual(outcome((await box.run(['status', late.id, '--json'])).json), ['cancelled', false, false, 'CANCELLED']);
  assert.equal((await box.ask()).code, 0);
});

test('what an interrupted prune had read is not forgotten by status or by the ceiling', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const never = (await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--deliver-timeout', '1'])).json;
  // A page sent the cancelled work's message; prune wrote that down, emptied the queue, and died.
  box.setQueue([]);
  box.setRecord(never.id, (record) => ({ ...record, prune_evidence: { state: 'sent', at: Date.now() } }));
  const status = (await box.run(['status', never.id, '--json'])).json;
  assert.deepEqual([status.sent, status.message_waiting, status.delivery.includes('was sent')], [true, false, true]);
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'RATE_LIMITED');
});

test("the daemon's own status reports are counted, and do not stand in the way of the next ask", async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const silent = (await box.ask({ FAKE_WGPT_SCENARIO: 'silent' }, ['--no-wait'])).json;
  await box.run(['status', silent.id], { FAKE_WGPT_SCENARIO: 'silent' });
  const cancelled = await box.run(['cancel', silent.id, '--json'], { FAKE_WGPT_SCENARIO: 'report' });
  assert.deepEqual([...outcome(cancelled.json), cancelled.json.daemon_messages], ['cancelled', true, false, 'CANCELLED', { sent: 0, queued: 1, unconfirmed: 0, current: true }]);
  // That report is addressed to the old chat. It is not this script's to remove, and it cannot
  // go into a new chat.
  assert.equal((await box.ask()).code, 0);
  const pruned = await box.restartThroughPrune();
  assert.equal(box.queue().filter((row) => row.generatedBy).length, 1);
  // The old chat's session folder holds what the model read there. While the report refers to
  // it the folder has to stay, and prune says so instead of passing over it.
  const session = path.join(box.data, 'sessions', silent.id);
  assert.equal(fs.existsSync(session), true);
  assert.ok(pruned.stdout.includes('kept 1 session folder') && pruned.stdout.includes(session));
  // A page that took the report without confirming it is counted apart from one still queued.
  box.setQueue(box.queue().map((row) => (row.generatedBy ? { ...row, state: 'browser', owner: 'page-1' } : row)));
  assert.deepEqual((await box.run(['status', silent.id, '--json'])).json.daemon_messages, { sent: 0, queued: 0, unconfirmed: 1, current: true });
  // A queue that cannot be read just now: the last numbers seen, and marked as such.
  const queueFile = path.join(box.data, 'state', 'session-input.json');
  fs.chmodSync(queueFile, 0o000);
  const blind = await box.run(['status', silent.id, '--json']);
  fs.chmodSync(queueFile, 0o600);
  assert.deepEqual(blind.json.daemon_messages, { sent: 0, queued: 0, unconfirmed: 1, current: false });
});

test('prune says so when a session folder could not be looked at, and what it did to the queue stands', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // An ask no page came for: its message is still in the queue.
  const done = await box.ask({ FAKE_WGPT_SCENARIO: 'none' }, ['--deliver-timeout', '1']);
  assert.deepEqual(outcome(done.json), ['timed_out', 'unknown', true, 'DELIVERY_TIMEOUT']);
  await box.wgpt(['daemon', 'stop']);
  const sessions = path.join(box.data, 'sessions');
  fs.mkdirSync(path.join(sessions, done.json.id), { recursive: true });
  fs.chmodSync(sessions, 0o000);
  const blind = await box.run(['prune']);
  fs.chmodSync(sessions, 0o700);
  assert.equal(blind.code, 4);
  assert.ok(blind.stderr.includes('PRUNE_INCOMPLETE') && blind.stderr.includes(done.json.id));
  // The message was withdrawn all the same, and the record does not go back on that.
  assert.deepEqual(box.queue(), []);
  assert.deepEqual(outcome((await box.run(['status', done.json.id, '--json'])).json), ['timed_out', false, false, 'DELIVERY_TIMEOUT']);
  assert.equal(fs.existsSync(path.join(sessions, done.json.id)), true);
  // The next prune looks at the folder again.
  const seen = await box.run(['prune']);
  assert.equal(seen.code, 0);
  assert.ok(seen.stdout.includes('removed 1 session folder'));
  assert.equal(fs.existsSync(path.join(sessions, done.json.id)), false);
});

test('an answer about files as they were is not replayed for files as they are', async (t) => {
  const box = sandbox(t);
  box.put('sub/old.txt', 'the old content\n');
  await box.ready();
  const id = '33333333-2222-4333-8444-555555555555';
  const args = ['ask', 'sub', '--project', box.project, '--question', 'Q', '--request-id', id, '--json'];
  const first = await box.run(args);
  assert.ok(first.json.advice.includes('the old content'));
  assert.equal((await box.run(args)).code, 0, 'unchanged files: the same answer again');
  fs.rmSync(path.join(box.project, 'sub', 'old.txt'));
  box.put('sub/new.txt', 'the new content\n');
  const changed = await box.run(args);
  assert.deepEqual([changed.code, changed.json.error.code], [4, 'REQUEST_CONFLICT']);
  assert.ok((await box.run(['wait', id, '--json'])).json.advice.includes('the old content'), 'the earlier answer is still there to read');
  assert.equal(box.calls('work start'), 1);
});

test('what turned up at the daemon while the copy waited for approval is seen before the hand-over', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // Clear when the copy was made; by the hand-over somebody has queued a new chat of their own.
  const result = await box.ask({ FAKE_WGPT_INTRUDER_AFTER: '1' });
  assert.deepEqual([result.code, result.json.error.code], [4, 'DAEMON_BUSY']);
  assert.equal(box.calls('work start'), 0);
  assert.deepEqual(box.waiting().map((entry) => [entry.sent, entry.start]), [[false, 'never']]);
});

// ---- the approval gate --------------------------------------------------------------------------

// Everything of the copy that an approval covers, as a caller can read it from the files.
const copyOf = (box, id) => ({
  message: fs.readFileSync(path.join(box.state, 'asks', id, 'message.md'), 'utf8'),
  app: fs.readFileSync(path.join(box.state, 'asks', id, 'copy', 'src', 'app.py'), 'utf8'),
});

test('ask shows the whole of what it would send and sends nothing until that is approved', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const id = crypto.randomUUID();
  const args = ['ask', 'src', '--project', box.project, '--question', 'Why does login fail?', '--context', 'Restarting did not help.', '--request-id', id, '--json'];
  const shown = await box.once(args);
  assert.deepEqual([shown.code, shown.json.state, shown.json.sent, shown.json.approval], [5, 'awaiting_approval', false, null]);
  assert.match(shown.json.digest, /^[0-9a-f]{64}$/);
  assert.equal(box.calls('work start'), 0);
  // What was made is the message and the masked files, and they are where the answer says.
  const copy = copyOf(box, id);
  assert.ok(copy.message.includes('Why does login fail?') && copy.message.includes('Restarting did not help.'));
  assert.equal(copy.app, `db_password = "${HIDDEN}"\nprint("hello")\n`);
  assert.equal(shown.json.message_path, path.join(box.state, 'asks', id, 'message.md'));
  assert.equal(shown.json.copy_path, path.join(box.state, 'asks', id, 'copy'));
  // `review` prints the same bytes with the same digest, the files' contents with --full.
  const review = (await box.once(['review', id, '--full', '--json'])).json;
  assert.deepEqual([review.digest, review.message, review.approval], [shown.json.digest, copy.message, null]);
  assert.deepEqual(review.files.map((file) => [file.rel, file.text]), [['_ADVISOR_FILES.md', fs.readFileSync(path.join(shown.json.copy_path, '_ADVISOR_FILES.md'), 'utf8')], ['src/app.py', copy.app]]);
  const printed = (await box.once(['review', id, '--full'])).stdout;
  for (const part of [`digest ${shown.json.digest}`, 'not approved', 'Why does login fail?', `db_password = "${HIDDEN}"`]) assert.ok(printed.includes(part), part);
  // Asking again, waiting, and looking change nothing: there is no approval.
  assert.equal((await box.once(args)).code, 5);
  assert.equal((await box.once(['wait', id, '--json'])).code, 5);
  assert.equal((await box.once(['status', id, '--json'])).json.state, 'awaiting_approval');
  assert.equal((await box.once([...args, '--no-wait'])).code, 5);
  assert.equal(box.calls('work start'), 0);
  // An approval is for one digest: the one that was shown. Anything else is refused.
  const wrong = shown.json.digest.replace(/^./, (first) => (first === '0' ? '1' : '0'));
  for (const [more, code, exit] of [[['--digest', wrong, '--by', 'lead'], 'DIGEST_MISMATCH', 4], [['--digest', shown.json.digest.slice(0, 12), '--by', 'lead'], 'USAGE', 2],
    [['--digest', shown.json.digest], 'USAGE', 2], [['--by', 'lead'], 'USAGE', 2]]) {
    const refused = await box.once(['approve', id, ...more, '--json']);
    assert.deepEqual([refused.code, refused.json.error.code], [exit, code], more.join(' '));
  }
  assert.equal((await box.once(args)).code, 5);
  const approved = await box.once(['approve', id, '--digest', shown.json.digest, '--by', 'lead', '--json']);
  assert.deepEqual([approved.code, approved.json.state, approved.json.approval.by], [0, 'awaiting_approval', 'lead']);
  assert.equal(box.calls('work start'), 0, 'approving sends nothing either');
  // The same call again sends exactly what was shown, once.
  const sent = await box.once(args);
  assert.deepEqual([sent.code, sent.json.state, sent.json.sent, sent.json.approval.by], [0, 'completed', true, 'lead']);
  assert.equal(box.calls('work start'), 1);
  assert.equal(box.works().at(-1).goal, copy.message);
  assert.ok(sent.json.advice.includes(`db_password = "${HIDDEN}"`));
  assert.equal((await box.once(args)).code, 0, 'and again: the same answer, nothing sent twice');
  assert.equal(box.calls('work start'), 1);
  // An ask that has gone out cannot be approved again, and its message is still on record.
  assert.equal((await box.once(['approve', id, '--digest', shown.json.digest, '--by', 'lead', '--json'])).json.error.code, 'NOT_WAITING');
  assert.deepEqual([(await box.once(['review', id, '--json'])).json.message, (await box.once(['review', id, '--json'])).json.files], [copy.message, null]);
});

test("what Git checks out of the copy is the approved bytes, whatever the files' attributes ask for", async (t) => {
  const box = sandbox(t);
  // Attributes that would have Git rewrite a file on checkout, among the files that are shown.
  box.put('src/.gitattributes', '* text eol=crlf\n*.txt ident\n');
  box.put('src/notes.txt', 'first\nsecond $Id$\n');
  await box.ready();
  const shown = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q', '--json']);
  assert.equal(shown.code, 5, shown.stderr);
  // The daemon makes its checkout with `git worktree add`, under the user's own Git settings.
  const checkout = path.join(box.root, 'checkout');
  await new Promise((resolve, reject) => {
    execFile('git', ['-c', 'core.autocrlf=true', 'worktree', 'add', '-q', '-b', 'consulted', checkout, 'HEAD'], { cwd: shown.json.copy_path }, (error, stdout, stderr) => (error ? reject(new Error(stderr)) : resolve()));
  });
  for (const rel of ['src/notes.txt', 'src/.gitattributes', '_ADVISOR_FILES.md']) {
    assert.deepEqual(fs.readFileSync(path.join(checkout, rel)), fs.readFileSync(path.join(shown.json.copy_path, rel)), rel);
  }
  assert.equal(fs.readFileSync(path.join(checkout, 'src/notes.txt'), 'utf8'), 'first\nsecond $Id$\n');
});

test('review writes out what a terminal would act on or not draw, in files and in the message', async (t) => {
  const box = sandbox(t);
  // A line a terminal would draw over, colours, text that runs the other way, a character
  // with no width, and Windows line ends.
  box.put('src/deploy.log', 'step 1\nDEPLOY_NOTE=InertOverdrawn\r[####] 100%\n\u001b[8mInertConcealed\u001b[0m\nsafe \u202eInertReversed\u202c\nzero\u200bwidth\r\nlast\r\n');
  // A sentence in "tag" characters, which draw as nothing at all; a flag made with them, a
  // joiner, a filler, a soft hyphen, a variation selector and blanks that are not the space.
  const tags = (word) => [...word].map((letter) => String.fromCodePoint(0xe0000 + letter.codePointAt(0))).join('');
  box.put('src/notes.md', `plain line${tags('hidden')}\nflag \u{1f3f4}${tags('gbeng')}\u{e007f} co\u034fmbined fill\u3164er soft\u00adhyphen star\u2b50\ufe0f no\u00a0break wide\u3000gap blank\u2800cell\n한글은 그대로\n`);
  // The spelling of an escape as it stands in a file, beside the character itself; one with
  // a combining mark on its first character, and one with a letter that takes no room after it.
  box.put('src/literal.txt', 'spelt <U+000D> here\rand <U+E0068> there, <b>bold</b> is as it was\nmarked <\u0323U+202E> too\njoined <\u1161U\u11a8+202E> too\n');
  // Characters that are drawn from right to left, which reorder the plain text around them
  // (letters, a mark on one, a sign and digits); and two files that differ only in where
  // their carriage return stands.
  box.put('src/rtl.txt', '\u05d0\u05b8\u05d1 <0016+U> \u05d2\n\u0640 \u0661\u0662\n');
  box.put('src/ends-a.txt', 'one\r\ntwo\n');
  box.put('src/ends-b.txt', 'one\ntwo\r\n');
  await box.ready();
  const shown = await box.once(['ask', 'src', '--project', box.project, '--question', 'Why \u001b[2Kis it slow?', '--json']);
  assert.equal(shown.code, 5, shown.stderr);
  const printed = (await box.once(['review', shown.json.id, '--full'])).stdout;
  assert.doesNotMatch(printed, /[^\P{Cc}\n\t]|[\p{Cf}\p{Zl}\p{Zp}\p{Co}\p{Cn}\p{Default_Ignorable_Code_Point}\u2800]|[^\P{Zs} ]/u, 'nothing a terminal would act on or not draw');
  for (const part of ['plain line<U+E0068><U+E0069><U+E0064><U+E0064><U+E0065><U+E006E>', 'src/notes.md  ', 'DEPLOY_NOTE=InertOverdrawn<U+000D>[####] 100%', '<U+001B>[8mInertConcealed<U+001B>[0m', 'safe <U+202E>InertReversed<U+202C>', 'zero<U+200B>width\nlast',
    'Why <U+001B>[2Kis it slow?', 'src/deploy.log  ', '6 control or invisible characters, written out as <U+XXXX>; 2 CRLF line ends', '===== message (1 control or invisible characters',
    'flag \u{1f3f4}<U+E0067><U+E0062><U+E0065><U+E006E><U+E0067><U+E007F> co<U+034F>mbined fill<U+3164>er soft<U+00AD>hyphen star\u2b50<U+FE0F> no<U+00A0>break wide<U+3000>gap blank<U+2800>cell', '한글은 그대로',
    // `<U+` is in what is printed only where the script wrote it: the file's own is spelt out.
    'spelt <U+003C>U+000D> here<U+000D>and <U+003C>U+E0068> there, <b>bold</b> is as it was', 'marked <U+003C>\u0323U+202E> too', 'joined <U+003C>\u1161U\u11a8+202E> too',
    // Characters of right-to-left scripts are left as they are and counted, every one of
    // them, with where to read them in the order they are stored in.
    'src/rtl.txt  27B  (7 characters of right-to-left scripts: a terminal draws their lines in another order than they are stored, --ascii shows the stored order)',
    'src/ends-a.txt  9B  (1 CRLF line ends)', 'src/ends-b.txt  9B  (1 CRLF line ends)']) {
    assert.ok(printed.includes(part), part);
  }
  // With --ascii nothing outside ASCII is left to a font or to the order a terminal draws in,
  // every character stands where it is stored, and it is still told from an escape.
  const ascii = (await box.once(['review', shown.json.id, '--full', '--ascii'])).stdout;
  assert.match(ascii, /^[\n\t\x20-\x7e]*$/);
  for (const part of ['<U+D55C><U+AE00><U+C740> <U+ADF8><U+B300><U+B85C>', 'spelt <U+003C>U+000D> here<U+000D>and', '<U+05D0><U+05B8><U+05D1> <0016+U> <U+05D2>',
    '===== src/ends-a.txt =====\none<U+000D>\ntwo\n', '===== src/ends-b.txt =====\none\ntwo<U+000D>\n', 'marked <<U+0323>U+202E> too', 'joined <<U+1161>U<U+11A8>+202E> too']) {
    assert.ok(ascii.includes(part), part);
  }
  // The object has the text as it is, and says how many such characters there are.
  const review = (await box.once(['review', shown.json.id, '--full', '--json'])).json;
  const log = review.files.find((file) => file.rel === 'src/deploy.log');
  assert.deepEqual([log.control_characters, log.crlf_line_ends, log.text], [6, 2, fs.readFileSync(path.join(shown.json.copy_path, 'src', 'deploy.log'), 'utf8')]);
  assert.ok(review.message.includes('Why \u001b[2Kis it slow?'));
  // What the daemon adds after the message is named in the object as well as on the screen.
  assert.deepEqual([review.added_by_daemon.in_digest, review.added_by_daemon.lines.length], [false, 5]);
  assert.ok(printed.includes('web-gpt-agent adds lines of its own after this message, which are not part of the digest: the work id,'));
  assert.doesNotMatch((await box.once(['list'])).stdout, /\u001b/);
});

// The records of the earlier versions of this script, as those versions wrote them. Their
// fields were compared with records the earlier commits really wrote: a record from before
// copies were shown is one of this version without `gate`, `digest`, `approval` and
// `message_sha256`; one of the first version that showed copies has `digest` and `approval`
// (worked out another way) and lacks `gate` and `message_sha256`; those of the versions after
// that are as this one's, with an earlier mark (they showed a copy with less of it written
// out).
const beforeCopies = ({ gate, digest, approval, message_sha256, ...old }) => old;
const firstShown = ({ gate, message_sha256, digest, approval, ...old }) => ({ ...old, digest: 'e'.repeat(64), approval: approval ? { ...approval, digest: 'e'.repeat(64) } : null });
const marked = (gate) => (record) => ({ ...record, gate });

test('a record written before copies were shown is still read, and is never approved or asked again', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const id = crypto.randomUUID();
  const done = await box.ask({}, ['--request-id', id]);
  assert.equal(done.code, 0, done.stderr);
  // A record of this version that lost what it was approved as is damage, not an old record.
  const whole = box.record(id);
  box.setRecord(id, ({ digest, approval, ...rest }) => ({ ...rest, approval: { by: approval.by, at: approval.at } }));
  assert.equal((await box.once(['status', id, '--json'])).json.error.code, 'STATE_DAMAGED');
  box.setRecord(id, () => beforeCopies(whole));
  assert.deepEqual((await box.once(['list', '--json'])).json.asks.map((entry) => [entry.state, entry.digest, entry.approval, entry.earlier_version]), [['completed', null, null, true]]);
  assert.equal((await box.once(['status', id, '--json'])).json.state, 'completed');
  assert.equal((await box.once(['wait', id, '--json'])).code, 0, 'its answer is still there');
  assert.equal((await box.once(['approve', id, '--digest', 'a'.repeat(64), '--by', 'lead', '--json'])).json.error.code, 'NOT_WAITING');
  assert.ok((await box.once(['review', id])).stdout.includes('made before copies were shown'));
  // The same call under its id: what that version recorded of the files cannot be compared,
  // so nothing is said about them having changed, and nothing is sent.
  const again = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q', '--request-id', id, '--json']);
  assert.deepEqual([again.code, again.json.error.code, box.calls('work start')], [4, 'EARLIER_VERSION', 1]);
  assert.equal((await box.ask()).code, 0, 'and the next ask goes its usual way');
});

for (const [which, asLeft] of [['first', firstShown], ['second', marked(1)], ['third', marked(2)]]) test(`what the ${which} version that showed copies left can be looked at, cancelled and pruned, and nothing of it is sent`, async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const noPage = { FAKE_WGPT_SCENARIO: 'none' };
  // A copy that version had shown and somebody had approved, still waiting.
  const waiting = crypto.randomUUID();
  const args = (id) => ['ask', 'src', '--project', box.project, '--question', 'Q', '--request-id', id, '--json'];
  const shown = await box.once(args(waiting));
  assert.equal((await box.once(['approve', waiting, '--digest', shown.json.digest, '--by', 'lead'])).code, 0);
  box.setRecord(waiting, asLeft);
  // An ask that version had handed over, its message still in the daemon's queue.
  const queued = crypto.randomUUID();
  const made = await box.once(args(queued));
  assert.equal((await box.once(['approve', queued, '--digest', made.json.digest, '--by', 'lead'])).code, 0);
  assert.equal((await box.once([...args(queued), '--no-wait'], noPage)).json.state, 'queued');
  box.setRecord(queued, asLeft);
  // Every command still reads the records.
  const listed = (await box.once(['list', '--json'], noPage)).json.asks.map((entry) => [entry.id, entry.state, entry.earlier_version]);
  assert.deepEqual(listed.sort(), [[queued, 'queued', true], [waiting, 'awaiting_approval', true]].sort());
  assert.equal((await box.once(['status', queued, '--json'], noPage)).json.state, 'queued');
  assert.equal((await box.ask(noPage)).json.error.code, 'BUSY');
  // The waiting copy is not approved, not sent and not taken for a changed one; it is shown
  // as what it is, and cancelling removes it.
  for (const call of [['approve', waiting, '--digest', box.record(waiting).digest, '--by', 'lead', '--json'], args(waiting)]) {
    const refused = await box.once(call, noPage);
    assert.deepEqual([refused.code, refused.json.error.code], [4, 'EARLIER_VERSION'], call[0]);
  }
  const review = await box.once(['review', waiting, '--full'], noPage);
  assert.ok(review.code === 0 && review.stdout.includes('recorded by an earlier version of this script') && review.stdout.includes('## Question\nQ'), review.stdout);
  assert.deepEqual(outcome((await box.once(['cancel', waiting, '--json'], noPage)).json), ['cancelled', false, false, 'CANCELLED']);
  assert.equal(fs.existsSync(path.join(box.state, 'asks', waiting, 'copy')), false);
  // The one in flight is not sent a second time by asking again; it is cancelled, and its
  // message is taken out of the queue by prune like any other.
  assert.equal((await box.once(args(queued), noPage)).json.error.code, 'EARLIER_VERSION');
  assert.deepEqual(outcome((await box.once(['cancel', queued, '--json'], noPage)).json), ['cancelled', 'unknown', true, 'CANCELLED']);
  assert.equal(box.calls('work start'), 1);
  const pruned = await box.restartThroughPrune();
  assert.ok(pruned.stdout.includes(' 1 queued message(s)'), pruned.stdout);
  assert.deepEqual(outcome((await box.once(['status', queued, '--json'])).json), ['cancelled', false, false, 'CANCELLED']);
  // An earlier version took another work's row, under the id of an ask it had never handed
  // over, for that ask's message, and wrote so. Such an ask has no message anywhere: the
  // record is read as saying so, and holds nothing back.
  box.setRecord(waiting, (record) => ({ ...record, sent: 'unknown', waiting: true }));
  assert.deepEqual(outcome((await box.once(['status', waiting, '--json'])).json), ['cancelled', false, false, 'CANCELLED']);
  assert.equal((await box.ask()).code, 0, 'and the next ask goes its usual way');
});

test('review of a copy that should be there and is not says so, and prints no approval', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const shown = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q', '--json']);
  const { id, digest } = shown.json;
  assert.equal((await box.once(['approve', id, '--digest', digest, '--by', 'lead'])).code, 0);
  // A cancel that died after it removed the copy and before it wrote the record.
  fs.rmSync(box.copyOf(id), { recursive: true });
  for (const more of [[], ['--full']]) {
    const review = await box.once(['review', id, ...more, '--json']);
    assert.deepEqual([review.code, review.json.error.code], [4, 'COPY_CHANGED']);
  }
  assert.equal((await box.once(['ask', 'src', '--project', box.project, '--question', 'Q', '--request-id', id, '--json'])).json.error.code, 'COPY_CHANGED');
  assert.equal(box.calls('work start'), 0);
  assert.deepEqual(outcome((await box.once(['cancel', id, '--json'])).json), ['cancelled', false, false, 'CANCELLED']);
});

test('the daemon and what was asked are looked at last: what changes during the hand-over is seen', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const question = path.join(box.root, 'question.md');
  const context = path.join(box.root, 'context.md');
  const prepare = async () => {
    fs.writeFileSync(question, 'Why does it fail?\n');
    fs.writeFileSync(context, 'Restarting did not help.\n');
    box.put('src/app.py', 'print("hello")\n');
    const id = crypto.randomUUID();
    const args = ['ask', 'src', '--project', box.project, '--question-file', question, '--context-file', context, '--request-id', id, '--json'];
    const shown = await box.once(args);
    assert.equal(shown.code, 5, shown.stderr);
    assert.equal((await box.once(['approve', id, '--digest', shown.json.digest, '--by', 'lead'])).code, 0);
    return { id, args };
  };
  // A `wgpt` that saves a file when the script lists the daemon's works, which is the last
  // thing it asks the daemon before the start.
  const saving = path.join(box.root, 'saving-wgpt.js');
  fs.writeFileSync(saving, `'use strict';\nif (process.argv[2] === 'work' && process.argv[3] === 'list') require('node:fs').writeFileSync(process.env.SAVE_FILE, process.env.SAVE_TEXT);\nrequire(${JSON.stringify(FAKE)});\n`);
  for (const [file, text] of [[question, 'Why does it fail on Tuesdays?\n'], [context, 'Restarting helped once.\n'], [path.join(box.project, 'src', 'app.py'), 'print("changed")\n']]) {
    const ask = await prepare();
    const refused = await box.once(ask.args, { WEB_PRO_WGPT: saving, SAVE_FILE: file, SAVE_TEXT: text });
    assert.deepEqual([refused.code, refused.json.error.code, fs.readFileSync(file, 'utf8')], [4, 'REQUEST_CONFLICT', text], file);
    assert.equal(box.calls('work start'), 0, 'the approved copy of what was there before is not sent');
    await box.once(['cancel', ask.id]);
  }
  // The project is named by a link (`current`), and the link is turned to another release
  // during the hand-over: the copy of the release that was read is not sent for the other.
  const releases = { a: path.join(box.root, 'release-a'), b: path.join(box.root, 'release-b') };
  for (const [name, dir] of Object.entries(releases)) {
    fs.mkdirSync(path.join(dir, 'src'), { recursive: true });
    fs.writeFileSync(path.join(dir, 'src', 'app.py'), `print("release ${name}")\n`);
  }
  const current = path.join(box.root, 'current');
  fs.symlinkSync(releases.a, current);
  const linked = ['ask', 'src', '--project', current, '--question', 'Q', '--request-id', crypto.randomUUID(), '--json'];
  const copied = await box.once(linked);
  assert.equal((await box.once(['approve', copied.json.id, '--digest', copied.json.digest, '--by', 'lead'])).code, 0);
  const turning = path.join(box.root, 'turning-wgpt.js');
  fs.writeFileSync(turning, `'use strict';\nconst fs = require('node:fs');\nif (process.argv[2] === 'work' && process.argv[3] === 'list') { fs.rmSync(${JSON.stringify(current)}); fs.symlinkSync(${JSON.stringify(releases.b)}, ${JSON.stringify(current)}); }\nrequire(${JSON.stringify(FAKE)});\n`);
  const turned = await box.once(linked, { WEB_PRO_WGPT: turning });
  assert.deepEqual([turned.code, turned.json.error.code, box.calls('work start')], [4, 'REQUEST_CONFLICT', 0]);
  await box.once(['cancel', copied.json.id]);
  // Somebody else starts work on the daemon while the script reads the project once more:
  // the daemon is looked at after that, so it is seen, and the copy stays where it is.
  const ask = await prepare();
  const theirs = crypto.randomUUID();
  const intruding = box.preload('intrude.cjs', `const files = require('node:fs').promises; const real = files.realpath; let done = false;
files.realpath = async function (file, ...rest) {
  if (!done && String(file) === ${JSON.stringify(box.project)}) {
    done = true;
    const other = ${JSON.stringify(path.join(box.root, 'intruder'))};
    require('node:fs').mkdirSync(require('node:path').join(other, '.git'), { recursive: true });
    require('node:child_process').execFileSync(process.execPath, [${JSON.stringify(FAKE)}, 'work', 'start', '--project', other, '--goal', 'theirs', '--request-id', ${JSON.stringify(theirs)}, '--data-dir', process.env.WEB_PRO_DATA_DIR], { env: { ...process.env, NODE_OPTIONS: '', FAKE_WGPT_SCENARIO: 'none' } });
  }
  return real.call(this, file, ...rest);
};`);
  const held = await box.once(ask.args, intruding);
  assert.deepEqual([held.code, held.json.error.code], [4, 'DAEMON_BUSY']);
  assert.deepEqual(box.works().map((work) => work.request_id), [theirs]);
  assert.deepEqual([box.record(ask.id).state, box.record(ask.id).start], ['awaiting_approval', 'never']);
});

test('an approval does not outlive a change to the copy, the files or the question', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const prepare = async (question = 'Q', how = ['--question', question]) => {
    const id = crypto.randomUUID();
    const args = ['ask', 'src', '--project', box.project, ...how, '--request-id', id, '--json'];
    const shown = await box.once(args);
    assert.equal(shown.code, 5, shown.stderr);
    return { id, args, digest: shown.json.digest };
  };
  const approve = async ({ id, digest }) => assert.equal((await box.once(['approve', id, '--digest', digest, '--by', 'lead'])).code, 0);
  // (The copy is read-only: whoever changes it changes its modes first.)
  const copyFile = (id, ...rel) => (rel[0] === 'copy' ? path.join(box.copyOf(id), ...rel.slice(1)) : path.join(box.state, 'asks', id, ...rel));

  // As it is made, a file of the copy cannot be saved over, added to or removed by accident.
  const guarded = await prepare();
  const kept = path.join(box.state, 'asks', guarded.id, 'copy');
  for (const attempt of [() => fs.appendFileSync(path.join(kept, 'src', 'app.py'), '# saved by an editor\n'), () => fs.writeFileSync(path.join(kept, 'extra.txt'), 'x'),
    () => fs.rmSync(path.join(kept, 'src', 'app.py')), () => fs.renameSync(path.join(kept, 'src'), path.join(kept, 'moved'))]) {
    assert.throws(attempt, (error) => ['EACCES', 'EPERM'].includes(error.code));
  }
  assert.equal((await box.once(['cancel', guarded.id, '--json'])).json.state, 'cancelled');
  assert.equal(fs.existsSync(kept), false, 'and the script still removes it');

  // The copy on disk is changed after it was approved: a file, the message, a file added.
  for (const change of [
    (id) => fs.appendFileSync(copyFile(id, 'copy', 'src', 'app.py'), 'token = "InertAfterApproval"\n'),
    (id) => fs.appendFileSync(copyFile(id, 'message.md'), '\nAlso: InertAfterApproval\n'),
    (id) => fs.writeFileSync(copyFile(id, 'copy', 'extra.txt'), 'InertAfterApproval\n'),
    (id) => fs.rmSync(copyFile(id, 'copy', 'src', 'app.py')),
  ]) {
    const ask = await prepare();
    await approve(ask);
    change(ask.id);
    const refused = await box.once(ask.args);
    assert.deepEqual([refused.code, refused.json.error.code], [4, 'COPY_CHANGED']);
    assert.equal((await box.once(['review', ask.id, '--json'])).json.error.code, 'COPY_CHANGED');
    assert.equal((await box.once(['cancel', ask.id, '--json'])).json.state, 'cancelled');
  }
  // The message file is changed in its bytes only: what it decodes to is the same text. (A
  // question that holds U+FFFD comes from a file: as an argument it could be what is left of
  // bytes that were not UTF-8, and is refused.)
  const replacement = path.join(box.root, 'replacement.md');
  fs.writeFileSync(replacement, 'What does \ufffd stand for here?\n');
  const asArgument = await box.once(['ask', 'src', '--project', box.project, '--question', 'What does \ufffd stand for here?', '--json']);
  assert.deepEqual([asArgument.code, asArgument.json.error.code], [2, 'USAGE']);
  const bytes = await prepare(null, ['--question-file', replacement]);
  await approve(bytes);
  const raw = fs.readFileSync(copyFile(bytes.id, 'message.md'));
  const at = raw.indexOf(Buffer.from('\ufffd', 'utf8'));
  fs.writeFileSync(copyFile(bytes.id, 'message.md'), Buffer.concat([raw.subarray(0, at), Buffer.from([0xff]), raw.subarray(at + 3)]));
  assert.equal(fs.readFileSync(copyFile(bytes.id, 'message.md'), 'utf8'), raw.toString('utf8'), 'the same text when decoded');
  assert.equal((await box.once(bytes.args)).json.error.code, 'COPY_CHANGED');
  await box.once(['cancel', bytes.id]);
  // It is changed before the approval: the digest that was shown no longer names it.
  const early = await prepare();
  fs.appendFileSync(copyFile(early.id, 'copy', 'src', 'app.py'), '# later\n');
  assert.equal((await box.once(['approve', early.id, '--digest', early.digest, '--by', 'lead', '--json'])).json.error.code, 'COPY_CHANGED');
  await box.once(['cancel', early.id]);
  // The project's files change after the approval: the approved copy is not sent in their place.
  const stale = await prepare();
  await approve(stale);
  box.put('src/app.py', 'print("changed")\n');
  const conflict = await box.once(stale.args);
  assert.deepEqual([conflict.code, conflict.json.error.code], [4, 'REQUEST_CONFLICT']);
  assert.equal((await box.once(['cancel', stale.id, '--json'])).json.state, 'cancelled');
  // A change that the copy would not show, because the value is replaced either way, is a
  // change of the files all the same.
  box.put('src/app.py', 'db_password = "hunter2hunter2"\nprint("hello")\n');
  const hidden = await prepare();
  await approve(hidden);
  box.put('src/app.py', 'db_password = "another9another9"\nprint("hello")\n');
  assert.equal((await box.once(hidden.args)).json.error.code, 'REQUEST_CONFLICT');
  await box.once(['cancel', hidden.id]);
  // Another question under the approved id, and an approval with another ask's digest: of
  // another question, and of the very same question and files under another id.
  const first = await prepare('first question');
  const second = await prepare('second question');
  const twin = await prepare('first question');
  assert.notEqual(twin.digest, first.digest, 'a digest names its ask as well as its bytes');
  await approve(first);
  assert.equal((await box.once(first.args.map((arg) => (arg === 'first question' ? 'another question' : arg)))).json.error.code, 'REQUEST_CONFLICT');
  assert.equal((await box.once(['approve', second.id, '--digest', first.digest, '--by', 'lead', '--json'])).json.error.code, 'DIGEST_MISMATCH');
  assert.equal((await box.once(['approve', twin.id, '--digest', first.digest, '--by', 'lead', '--json'])).json.error.code, 'DIGEST_MISMATCH');
  assert.equal((await box.once(twin.args)).code, 5, 'the twin still waits');
  await box.once(['cancel', twin.id]);
  assert.equal((await box.once(second.args)).code, 5, 'the other copy still waits');
  assert.equal(box.calls('work start'), 0, 'none of this sent anything');
  // What was approved, and only that, goes out.
  assert.equal((await box.once(first.args)).code, 0);
  assert.equal(box.calls('work start'), 1);
  assert.ok(box.works().at(-1).goal.includes('first question'));
});

test("a message under the id of an ask that was never handed over is somebody else's and is left alone", async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const shown = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q', '--json']);
  assert.equal(shown.code, 5, shown.stderr);
  // Another user of this daemon queues a new chat under that very id.
  const theirs = { id: shown.json.id, sessionId: 'theirs', opening: true, state: 'queued' };
  fs.mkdirSync(path.join(box.data, 'state'), { recursive: true });
  box.setQueue([theirs]);
  const cancelled = await box.once(['cancel', shown.json.id, '--json']);
  assert.deepEqual([cancelled.code, ...outcome(cancelled.json)], [0, 'cancelled', false, false, 'CANCELLED']);
  // It is not this script's message: a new ask is refused as on any daemon that is in use,
  // and `prune` does not take the row out.
  assert.equal((await box.ask()).json.error.code, 'DAEMON_BUSY');
  await box.restartThroughPrune();
  assert.deepEqual(box.queue().filter((row) => row.id === shown.json.id), [theirs]);
  assert.deepEqual(outcome((await box.once(['status', shown.json.id, '--json'])).json), ['cancelled', false, false, 'CANCELLED']);
  // The same when the queue cannot be read at all: nothing of this ask could be in it.
  box.setQueue([]);
  const again = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q', '--json']);
  assert.equal(again.code, 5, again.stderr);
  fs.writeFileSync(path.join(box.data, 'state', 'session-input.json'), '{ not json');
  assert.deepEqual(outcome((await box.once(['cancel', again.json.id, '--json'])).json), ['cancelled', false, false, 'CANCELLED']);
});

test('an ask killed while it wrote its first record never was, and blocks nothing', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  // What is left when the command dies between writing its first record and naming it.
  const id = crypto.randomUUID();
  fs.mkdirSync(path.join(box.state, 'asks', id), { recursive: true });
  fs.writeFileSync(path.join(box.state, 'asks', id, 'ask.json.tmp'), JSON.stringify({ id, state: 'preparing', start: 'never' }));
  // A command that holds no lock reads past it and removes nothing; one that does, tidies it.
  assert.deepEqual((await box.once(['list', '--json'])).json.asks, []);
  assert.equal(fs.existsSync(path.join(box.state, 'asks', id, 'ask.json.tmp')), true);
  assert.equal((await box.once(['status', id, '--json'])).json.error.code, 'NOT_FOUND');
  assert.equal(fs.existsSync(path.join(box.state, 'asks', id)), false);
  assert.equal((await box.ask({}, ['--request-id', id])).code, 0, 'and the id can be used');
  // A folder that holds anything else without a record is still damage.
  const odd = crypto.randomUUID();
  fs.mkdirSync(path.join(box.state, 'asks', odd, 'copy'), { recursive: true });
  assert.equal((await box.once(['list', '--json'])).json.error.code, 'STATE_DAMAGED');
});

test('review of an ask that was handed over shows its copy while it is there, and never a changed message', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const id = crypto.randomUUID();
  const args = ['ask', 'src', '--project', box.project, '--question', 'Q', '--request-id', id, '--json'];
  const shown = await box.once(args);
  assert.equal((await box.once(['approve', id, '--digest', shown.json.digest, '--by', 'lead'])).code, 0);
  const noPage = { FAKE_WGPT_SCENARIO: 'none' };
  const queued = await box.once([...args, '--no-wait'], noPage);
  assert.equal(queued.json.state, 'queued', queued.stderr);
  // Handed over and not ended: the copy is there, and is shown as what was approved.
  const open = (await box.once(['review', id, '--full', '--json'])).json;
  assert.deepEqual([open.digest, open.approval.by, open.files.map((file) => file.rel)], [shown.json.digest, 'lead', ['_ADVISOR_FILES.md', 'src/app.py']]);
  fs.appendFileSync(path.join(box.copyOf(id), 'src', 'app.py'), '# later\n');
  assert.equal((await box.once(['review', id, '--json'])).json.error.code, 'COPY_CHANGED');
  // Ended: the copy is gone and the message is kept; a message that is no longer the one that
  // was approved is not printed under that approval.
  assert.equal((await box.once(['cancel', id, '--json'], noPage)).json.state, 'cancelled');
  const ended = (await box.once(['review', id, '--json'])).json;
  assert.deepEqual([ended.files, ended.message.includes('## Question\nQ')], [null, true]);
  fs.appendFileSync(path.join(box.state, 'asks', id, 'message.md'), '\nAnd one more thing.\n');
  assert.equal((await box.once(['review', id, '--json'])).json.error.code, 'COPY_CHANGED');
});

test('a question or context that is not UTF-8 text is refused before any copy is made', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const utf16 = path.join(box.root, 'question-utf16.md');
  fs.writeFileSync(utf16, Buffer.from('\ufeffWhy is it slow?', 'utf16le'));
  const latin1 = path.join(box.root, 'context-latin1.md');
  fs.writeFileSync(latin1, Buffer.from('caf\u00e9', 'latin1'));
  for (const more of [['--question-file', utf16], ['--question', 'Q', '--context-file', latin1]]) {
    const refused = await box.once(['ask', 'src', '--project', box.project, ...more, '--json']);
    assert.deepEqual([refused.code, refused.json.error.code], [2, 'USAGE'], more.join(' '));
  }
  assert.equal(fs.existsSync(path.join(box.state, 'asks')) ? fs.readdirSync(path.join(box.state, 'asks')).length : 0, 0);
});

test('a copy that waits is cancelled without a daemon, counts for nothing, and keeps nothing', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const ids = [];
  // Several copies may wait at once, and none of them is a question sent today.
  for (let index = 0; index < 3; index += 1) {
    const shown = await box.once(['ask', 'src', '--project', box.project, '--question', `Q${index}`, '--json'], { WEB_PRO_MAX_PER_DAY: '1' });
    assert.equal(shown.code, 5, shown.stderr);
    ids.push(shown.json.id);
  }
  assert.deepEqual((await box.once(['list', '--json'])).json.asks.map((entry) => entry.state), ['awaiting_approval', 'awaiting_approval', 'awaiting_approval']);
  await box.wgpt(['daemon', 'stop']);
  const cancelled = await box.once(['cancel', ids[0], '--json']);
  assert.deepEqual([cancelled.code, ...outcome(cancelled.json)], [0, 'cancelled', false, false, 'CANCELLED']);
  assert.equal(fs.existsSync(path.join(box.state, 'asks', ids[0], 'copy')), false);
  assert.equal((await box.once(['approve', ids[0], '--digest', 'a'.repeat(64), '--by', 'lead', '--json'])).json.error.code, 'NOT_WAITING');
  // With the daemon stopped an approved copy stays where it is.
  const digest = box.record(ids[1]).digest;
  assert.equal((await box.once(['approve', ids[1], '--digest', digest, '--by', 'lead'])).code, 0);
  const stopped = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q1', '--request-id', ids[1], '--json']);
  assert.deepEqual([stopped.code, stopped.json.error.code], [3, 'DAEMON_NOT_RUNNING']);
  assert.equal(box.record(ids[1]).state, 'awaiting_approval');
  await box.wgpt(['daemon', 'start', '--browser']);
  assert.equal((await box.once(['ask', 'src', '--project', box.project, '--question', 'Q1', '--request-id', ids[1], '--json'], { WEB_PRO_MAX_PER_DAY: '1' })).code, 0);
  // That one was sent today: the ceiling now holds the third back, approved or not.
  assert.equal((await box.once(['approve', ids[2], '--digest', box.record(ids[2]).digest, '--by', 'lead'])).code, 0);
  const limited = await box.once(['ask', 'src', '--project', box.project, '--question', 'Q2', '--request-id', ids[2], '--json'], { WEB_PRO_MAX_PER_DAY: '1' });
  assert.deepEqual([limited.code, limited.json.error.code], [4, 'RATE_LIMITED']);
  assert.equal(box.calls('work start'), 1);
});

test('a message a page was allowed to send today counts today, whenever it was written', async (t) => {
  const box = sandbox(t);
  box.seed();
  await box.ready();
  const maybe = (await box.ask({ FAKE_WGPT_SCENARIO: 'authorized' }, ['--deliver-timeout', '1'])).json;
  box.setRecord(maybe.id, (record) => ({ ...record, created_at: Date.now() - 30 * 3600 * 1000 }));
  await box.restartThroughPrune();
  assert.deepEqual(outcome((await box.run(['status', maybe.id, '--json'])).json), ['timed_out', 'unknown', false, 'DELIVERY_TIMEOUT']);
  assert.equal((await box.ask({ WEB_PRO_MAX_PER_DAY: '1' })).json.error.code, 'RATE_LIMITED');
});
