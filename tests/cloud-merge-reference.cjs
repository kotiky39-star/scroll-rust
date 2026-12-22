// Differential oracle for original Scroll 50f9cda's offline JSON functions only.
// No network helpers, storage, providers or Android APIs are loaded/evaluated.
const fs = require('node:fs');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const src = fs.readFileSync(process.env.SCROLL_REFERENCE_JS);
assert.equal(createHash('sha256').update(src).digest('hex'),
  '7bf6613e64f150e29f99b7594bb503231c9050ce301128c1cc21dab8f13ac4e4');
const lines = src.toString('utf8').split('\n');
const range = (start,end) => lines.slice(start-1,end).join('\n');
const body = JSON.parse(fs.readFileSync(0,'utf8'));
const ctx = vm.createContext({body},{codeGeneration:{strings:false,wasm:false}});
vm.runInContext([range(21,153),range(4240,4263),
  'state = sanitizeState(body); this.out = JSON.stringify(syncPayload());'
].join('\n'),ctx,{timeout:1000});
process.stdout.write(ctx.out);
