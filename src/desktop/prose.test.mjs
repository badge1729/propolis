import test from 'node:test';
import assert from 'node:assert/strict';
import {prose} from '../ui/content.js';

const records=new Map([['@3',{title:'Parity <lemma> "n"'}]]);

test('handoffs preserve line breaks, lists, headings and original case numbers',()=>{
  const note=['## Handoff','**Result** Even sums','**Next** Try `n = 0`','',
    '### Cases','2. Odd','4) Even','- Compare endpoints','* Check bounds'].join('\r\n');
  assert.equal(prose(note,records),'<div class="prose"><h2>Handoff</h2>'+
    '<p><strong>Result</strong> Even sums\n<strong>Next</strong> Try <code>n = 0</code></p>'+
    '<h3>Cases</h3><ol><li value="2">Odd</li>\n<li value="4">Even</li></ol>'+
    '<ul><li>Compare endpoints</li>\n<li>Check bounds</li></ul></div>');
});

test('only existing standalone record IDs become buttons and their titles stay text',()=>{
  const html=prose('Use (@3). @34, @4, mail@3, α@3, @3x, `@3`.',records);
  assert.equal(html.match(/<button/g)?.length,1);
  assert.match(html,/data-act="inspect" data-id="@3"/);
  assert.match(html,/aria-label="Open @3 · Parity &lt;lemma&gt; &quot;n&quot;"/);
  assert.match(html,/@34, @4, mail@3, α@3, @3x, <code>@3<\/code>/);
  assert.doesNotMatch(prose('See @3',new Map()),/<button/);
});

test('notes never expose user markup or parse code and formulas as handoff instructions',()=>{
  const html=prose(['# <img src=x>', '[url](javascript:alert(1))', 'x_n**2 < y_n**2',
    '$x_n < 1 + @3$', '$$', '- x + y', '$$', '\\[', '**x**', '\\]',
    '```lean','@3 <script>x</script>','- **Case**','```','```','<br>'].join('\n'),records);
  assert.doesNotMatch(html,/<(?:img|a|button|script|strong|li|br)\b/);
  assert.ok(html.includes('x_n**2 &lt; y_n**2\n$x_n &lt; 1 + @3$'));
  assert.ok(html.includes('<pre>@3 &lt;script&gt;x&lt;/script&gt;\n- **Case**</pre>'));
  assert.ok(html.includes('<pre>&lt;br&gt;</pre>'));
});

test('very large notes fall back to a single escaped text block',()=>{
  const source='@3 '.repeat(60001);
  assert.equal(prose(source+'<end>',records),'<div class="prose"><p>'+source+'&lt;end&gt;</p></div>');
});
