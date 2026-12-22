// Independent, offline differential check for the original reference at 50f9cda.
// This harness is run with synthetic input from the Rust exporter on stdin. The
// digest pins the source from which only the state normalizer and merger lines
// are evaluated; no references to its browser, local storage or network layer.
const fs = require('node:fs');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const src = fs.readFileSync(process.env.SCROLL_REFERENCE_JS);
assert.equal(createHash('sha256').update(src).digest('hex'), '7bf6613e64f150e29f99b7594bb503231c9050ce301128c1cc21dab8f13ac4e4');
const lines = src.toString('utf8').split('\n');
function section(from,to) { return lines.slice(from-1,to).join('\n'); }
const data=JSON.parse(fs.readFileSync(0,'utf8'));
assert.equal(data.app,'tush'); assert.equal(data.version,2);
const ctx=vm.createContext({remote:data.state},{codeGeneration:{strings:false,wasm:false}});
vm.runInContext([
  section(21,153), section(4264,4399),
  'function save() {}',
  'state = sanitizeState({}); state.settings.incognito = true;',
  'mergeSyncedState(remote); mergeSyncedState(remote);',
  'this.result = JSON.stringify(state);'
].join('\n'),ctx,{timeout:1000});
const s=JSON.parse(ctx.result);
assert.equal(s.library['senkuro:forest'].title,'Лес'); assert.equal(s.library['senkuro:forest'].shelf,'planned');
assert.equal(s.progress['senkuro:forest'].page,2); assert.equal(s.read['senkuro:42'],true);
assert.equal(s.bookmarks.length,1); assert.equal(s.notes['senkuro:42'].text,data.state.notes['senkuro:42'].text);
assert.equal(s.settings.incognito,true); assert.equal(Object.keys(s.downloads).length,0);
process.stdout.write('original v2 sanitizer and repeated merge: OK\n');
