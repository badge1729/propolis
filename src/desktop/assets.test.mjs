import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync, readdirSync} from 'node:fs';
import {basename} from 'node:path';
import test from 'node:test';
import {bindLens} from '../../tools/desktop/lens.js';

test('segmented labels follow the glass through release and return to native text at rest',()=>{
  const changes=[],tints={pill:'normal',lens:'amber'};
  const draw=function(shapes,layer){this[layer]=shapes};
  const surface={setShapes:draw};
  const unbind=bindLens(surface,tints,value=>changes.push(value));
  const still=[{role:'body'},{role:'pill'}];
  const moving=[{role:'body'},{role:'lens',magnify:1.1}];
  surface.setShapes(still,'lens');
  surface.setShapes(moving,'lens');
  surface.setShapes([],'hover');
  surface.setShapes(moving,'lens');
  assert.deepEqual(changes,[true]);
  assert.deepEqual(surface.lens[1],{role:'lens',magnify:1.1,tint:'amber'});
  surface.setShapes(still,'lens');
  assert.deepEqual(changes,[true,false]);
  assert.equal(surface.lens[1].tint,'normal');
  surface.setShapes(moving,'lens');
  unbind();
  assert.deepEqual(changes,[true,false,true,false]);
  assert.equal(surface.setShapes,draw);
});

test('WebView2 redistributables match the documented package files', () => {
  const dir = new URL('./webview2/', import.meta.url);
  const guide = readFileSync(new URL('./README.md', import.meta.url), 'utf8');
  const rows = guide.matchAll(/\| `([^`]+\.dll)` \| `([a-f0-9]{64})` \|/g);
  const files = ['LICENSE.txt'];
  for (const [, path, digest] of rows) {
    const name = basename(path);
    files.push(name);
    const bytes = readFileSync(new URL(name, dir));
    assert.equal(createHash('sha256').update(bytes).digest('hex'), digest, name);
  }
  assert.equal(files.length, 4);
  assert.deepEqual(readdirSync(dir).sort(), files.sort());
});
