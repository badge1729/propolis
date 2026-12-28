import test from 'node:test';
import assert from 'node:assert/strict';
import {graph} from '../ui/graph.js';
import {connections,drawMap,focusMap,workspaceMap,route} from '../ui/map.js';
import {displayTitle,organize} from '../ui/organization.js';

const problem={id:'r',type:'problem',title:'Odd sums',agent:'lead'};
const shared=[
  {id:'@4',type:'experiment',agent:'lab',area:'Bounds'},
  {id:'@3',type:'handoff',agent:'lab',area:'Bounds'},
  {id:'@2',type:'proof',agent:'lean',area:'Bounds'},
  {id:'@1',type:'approach',agent:'lead',area:'Bounds'},
  {id:'@5',type:'reference',agent:'lean',area:'main'},
  {id:'@6',type:'note',agent:'lead',area:'Notes'},
  {id:'@7',type:'note',agent:'lead'},
  problem
];

test('handoffs lead a shared area across agents, without confusing areas and fallback folders',()=>{
  const areas=organize(shared);
  assert.deepEqual(areas.map(g=>g.name),['Conjecture','Bounds','main','Notes','Notes']);
  assert.equal(new Set(areas.map(g=>g.id)).size,5);
  assert.deepEqual(areas[1].rows.map(i=>i.id),['@3','@1','@2','@4']);
  assert.deepEqual(organize([...shared].reverse()),areas);
  const agents=organize(shared,'agent');
  assert.deepEqual(agents.map(g=>g.name),['Conjecture','lab','lead','lean']);
  assert.deepEqual(agents[1].rows.map(i=>i.id),['@3','@4']);
  assert.equal(agents.flatMap(g=>g.rows).length,shared.length);
});

test('old code-only headings receive display labels without mutating saved titles',()=>{
  const byId=new Map([['r',problem]]);
  const proof={type:'proof',id:'@1',title:'exact h',content:'exact h',conclusion:{id:'r',rel:'refutes'}};
  assert.equal(displayTitle(proof,byId),'Refutation attempt · Odd sums');
  assert.equal(proof.title,'exact h');
  assert.equal(displayTitle({...proof,title:'Parity counterexample'},byId),'Parity counterexample');
  assert.equal(displayTitle({id:'@2',type:'definition',title:'import Init',content:'import Init\ndef x := 4'},byId),'Lean declarations · @2');
});

function checkScene(scene){
  const boxes=[...scene.cards.values(),...scene.headers.map(h=>({...h,height:27}))];
  for(const [idx,a] of boxes.entries()){
    assert.ok(a.x>=0&&a.y>=0&&a.x+a.width<=scene.width&&a.y+a.height<=scene.height);
    for(const b of boxes.slice(idx+1)){
      assert.ok(a.x+a.width<=b.x||b.x+b.width<=a.x||a.y+a.height<=b.y||b.y+b.height<=a.y,'overlapping boxes');
    }
  }
  for(const edge of scene.links){
    const {path}=route(scene,edge);
    assert.match(path,/^M/);
    assert.doesNotMatch(path,/NaN|undefined|Infinity/);
  }
}

test('crowded maps include every neighbor and all components at narrow and wide sizes',()=>{
  const records=Array.from({length:85},(_,j)=>({
    id:'@'+(j+1),area:j%4?'Pairing':'Bounds',type:'note',agent:'lab'+j%7,
    from:j===0?[{id:'@2',rel:'supports'},{id:'@3',rel:'input',stale:true}]:
      j%2?[{id:'@1',rel:'cites'},{id:'r',rel:'addresses'}]:[]
  }));
  const model=graph({format:'propolis/2',items:records,notebooks:[problem]});
  const {links,near}=connections(model);
  assert.equal(near.get('@1').size,43);
  for(const width of [440,520,655,720,1120,1600]){
    for(const by of ['area','agent']){
      const scene=workspaceMap(model.items,'r',by,links,width);
      assert.equal(scene.cards.size,86);
      assert.equal(scene.links.length,links.length);
      checkScene(scene);
    }
    const local=focusMap('@1',links,width);
    checkScene(local);
    assert.equal(local.cards.size,44);
    assert.equal(local.links.length,44);
    assert.match(local.cards.get('@3').relation,/stale/);
    assert.match(local.cards.get('@2').relation,/supports.*cites/);
    const alone=focusMap('@5',links,width);
    assert.deepEqual([...alone.cards.keys()],['@5']);
    assert.equal(alone.links.length,0);
    checkScene(alone);
  }
});

test('stale and current links stay distinct while missing records never become invented nodes',()=>{
  const model=graph({format:'propolis/2',items:[
    {id:'a',from:[{id:'b',rel:'uses',stale:true},{id:'b',rel:'inspired_by'},{id:'absent',rel:'uses'}]},
    {id:'b'}
  ]});
  const {links}=connections(model);
  const result=focusMap('a',links,900);
  assert.equal(result.links.length,2);
  assert.equal(result.cards.size,2);
  assert.notEqual(route(result,links[0]).path,route(result,links[1]).path);
  const filtered=workspaceMap([model.byId.get('b')],'r','area',links,900);
  assert.equal(filtered.links.length,0);
  checkScene(filtered);
});

test('map headers, IDs and accessible names cannot inject HTML',()=>{
  const unsafe='"><img src=x>';
  const scene=workspaceMap([{id:unsafe,area:unsafe},{id:'b'}],'r','area',
    [{from:unsafe,to:'b',stale:true}],900);
  const html=drawMap(scene,'b',()=>({html:'Safe',label:unsafe}));
  assert.doesNotMatch(html,/<img/);
  assert.match(html,/&lt;img/);
  assert.match(html,/wire stale/);
  assert.match(html,/aria-pressed="true"/);
});

test('only the selected map card receives the shared glass lens',()=>{
  const scene=workspaceMap(shared,'r','area',[],900);
  for(const id of ['r','@2','@4']){
    const html=drawMap(scene,id,()=>({html:'Record',label:'Open'}));
    const buttons=html.match(/<button\b.*?<\/button>/g);
    const selected=buttons.filter(card=>card.includes('data-slot="selection"'));
    assert.equal(selected.length,1);
    assert.ok(selected[0].includes('data-id="'+id+'" aria-pressed="true"'));
  }
});
