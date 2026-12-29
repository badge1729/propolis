import test from 'node:test';
import assert from 'node:assert/strict';
import {headingText,prose} from '../ui/content.js';

const records=new Map([['@3',{title:'Parity <lemma> "n"'}]]);

test('documents preserve line breaks, lists, headings and original case numbers',()=>{
  const note=['## Argument','**Result** Even sums','**Next** Try `n = 0`','',
    '### Cases','2. Odd','4) Even','- Compare endpoints','* Check bounds'].join('\r\n');
  assert.equal(prose(note,records),'<div class="prose"><h2>Argument</h2>'+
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

test('notes never expose user markup or parse code and formulas as formatted prose',()=>{
  const html=prose(['# <img src=x>', '[url](javascript:alert(1))', 'x_n**2 < y_n**2',
    '$x_n < 1 + @3$', '$$', '- x + y', '$$', '\\[', '**x**', '\\]',
    '```lean','@3 <script>x</script>','- **Case**','```','```','<br>'].join('\n'),records);
  assert.doesNotMatch(html,/<(?:img|a|button|script|strong|li|br)\b/);
  assert.ok(html.includes('x_n**2 &lt; y_n**2\n'));
  assert.match(html,/<annotation encoding="application\/x-tex">x_n &lt; 1 \+ @3<\/annotation>/);
  assert.equal(html.match(/<math\b/g).length,3);
  assert.ok(html.includes('<pre>@3 &lt;script&gt;x&lt;/script&gt;\n- **Case**</pre>'));
  assert.ok(html.includes('<pre>&lt;br&gt;</pre>'));
});

test('mixed notes preserve tables, nested cases and record pins without repeating the title',()=>{
  const note=['# Main argument','', '1. Use **@3**', '   - *Odd* case','   - Even case',
    '', '> Check the boundary.', '', '| Case | Bound |','|---|---|','| Odd | $n^2$ |'].join('\n');
  const html=prose(note,records,[{id:'@3',revision:1,rel:'uses'},{id:'@3',revision:2,rel:'related'}],'Main argument');
  assert.doesNotMatch(html,/Main argument/);
  assert.match(html,/<li value="1">Use <strong><button[^>]*data-act="pinned"[^>]*data-revision="1"/);
  assert.match(html,/<ul><li><em>Odd<\/em> case/);
  assert.match(html,/<blockquote><p>Check the boundary\.<\/p><\/blockquote>/);
  assert.match(html,/<thead><tr><th>Case<\/th><th>Bound<\/th>/);
  assert.match(html,/<td>Odd<\/td><td>.*<msup>/);
});

test('both math delimiter styles work inline, on their own lines and in headings',()=>{
  const html=prose(['Use \\(a_i\\) and $x^2$.','$$x=1$$','\\[','\\frac{a}{b}','\\]','Next.'].join('\n'));
  assert.equal(html.match(/<math\b/g).length,4);
  assert.equal(html.match(/display="block"/g).length,2);
  assert.match(html,/<mfrac>/);
  assert.match(html,/<p>Next\.<\/p>/);
  assert.match(headingText('# Bound for $x_i$'),/^Bound for .*<msub>/);
});

test('damaged formulas fall back to text and markup cannot create interactive elements',()=>{
  const html=prose(['$\\frac{a}{$ then **continue**', '\n`$x$ @3`',
    '\n$\\href{https://example.test}{bad}$', '\n![](bad.png)', '\n<img src="x">'].join('\n'),records);
  assert.match(html,/formula-source/);
  assert.match(html,/<strong>continue<\/strong>/);
  assert.match(html,/<code>\$x\$ @3<\/code>/);
  assert.doesNotMatch(html,/<(?:img|a|button|script|iframe)\b|\shref=/);
});

test('very large notes fall back to a single escaped text block',()=>{
  const source='@3 '.repeat(60001);
  assert.equal(prose(source+'<end>',records),'<div class="prose"><p>'+source+'&lt;end&gt;</p></div>');
});
