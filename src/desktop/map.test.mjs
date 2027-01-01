import test from 'node:test';
import assert from 'node:assert/strict';
import {graph} from '../ui/graph.js';
import {connections,drawMap,focusMap,mapWindow,proofMap,workspaceMap,route} from '../ui/map.js';
import {dependentLabel,organize} from '../ui/organization.js';
import {mapViewport} from '../ui/viewport.js';

const problem={id:'r',kind:'statement',isRoot:true,title:'Odd sums',agent:'lead'};
test('Home uses the workspace map renderer without binding navigation',t=>{
  const noop=()=>{},classList={toggle:noop};
  globalThis.ResizeObserver=class {observe(){} disconnect(){}};
  globalThis.document={activeElement:null};
  t.after(()=>{delete globalThis.ResizeObserver;delete globalThis.document});
  const layer={style:{},classList,contains:()=>false,querySelector:()=>null};
  const plane={inert:true,clientWidth:400,clientHeight:210,classList,querySelectorAll:()=>[],
    querySelector:key=>key==='.map-layer'?layer:null};
  const items=[problem,{id:'a',kind:'proof',title:'Parity',links:[{id:'r',rel:'proves'}]}];
  const {links}=connections(graph({root:'r',records:items}));
  const card=id=>({html:id,label:id});
  const view=mapViewport();
  const groups=organize(items);
  view.show(plane,{groups,id:'r',links,card});
  assert.equal(layer.innerHTML,drawMap(workspaceMap(groups,links,920),'r',card));
  assert.equal(plane.onpointerdown,undefined);
  assert.equal(plane.onkeydown,undefined);
  view.disconnect();
});
test('returning from Home binds each map gesture once',t=>{
  globalThis.ResizeObserver=class {observe(){} disconnect(){}};
  globalThis.document={activeElement:null};
  t.after(()=>{delete globalThis.ResizeObserver;delete globalThis.document});
  const classList={toggle(){}},layer={style:{},classList,contains:()=>false,querySelector:()=>null};
  const plane=Object.assign(new EventTarget(),{clientWidth:800,clientHeight:500,classList,style:{},
    getBoundingClientRect:()=>({x:0,y:0}),querySelector:()=>layer,querySelectorAll:()=>[]});
  const view=mapViewport();
  let rendered=0;
  const model={groups:organize([problem]),id:'r',links:[],card(id){rendered++;return {html:id,label:id}}};
  const show=()=>view.show(plane,{...model});
  const wheel=()=>plane.dispatchEvent(Object.assign(new Event('wheel',{cancelable:true}),
    {ctrlKey:true,deltaY:-100,clientX:0,clientY:0}));
  show();
  const transform=layer.style.transform;
  plane.clientHeight=650;
  show();
  assert.equal(rendered,1);
  assert.notEqual(layer.style.transform,transform);
  plane.clientWidth=1000;
  show();
  assert.equal(rendered,2);
  plane.clientHeight=0;
  model.groups=organize([problem,{id:'new'}]);
  show();
  plane.clientHeight=650;
  show();
  assert.match(layer.innerHTML,/data-id="new"/);
  wheel();
  const first=view.zoom;
  view.disconnect();
  show();
  wheel();
  assert.equal(view.zoom,first);
  view.disconnect();
  assert.ok(wheel());
});

test('map presses animate the selected card only on navigation and respect reduced motion',t=>{
  const noop=()=>{},classList={toggle:noop},animations=[];
  let reduced=false;
  globalThis.ResizeObserver=class {observe(){} disconnect(){}};
  globalThis.document={activeElement:null};
  globalThis.matchMedia=()=>({matches:reduced});
  t.after(()=>{delete globalThis.ResizeObserver;delete globalThis.document;delete globalThis.matchMedia});
  const layer={style:{},classList,contains:()=>false,querySelector:()=>null};
  const selected={getAnimations:()=>[],animate:frames=>animations.push(frames)};
  const plane={clientWidth:800,clientHeight:500,classList,querySelectorAll:()=>[],addEventListener:noop,
    style:{},querySelector:key=>key==='.node[aria-pressed=true]'?selected:layer};
  const view=mapViewport();
  view.show(plane,{groups:organize([problem]),id:'r',links:[],card:id=>({html:id,label:id})});
  view.scale(1.5);
  assert.equal(animations.length,0);
  view.press();
  reduced=true;
  view.press();
  assert.equal(animations.length,1);
  assert.equal(animations[0][0].transform,'scale(1)');
  assert.ok(animations[0].every(frame=>frame.transform.startsWith('scale(')));
  assert.equal(animations[0].at(-1).transform,'scale(1)');
  view.disconnect();
});
const shared=[
  {id:'@4',kind:'program',agent:'lab',area:'Bounds'},
  {id:'@3',kind:'document',agent:'lab',area:'Bounds'},
  {id:'@2',kind:'proof',agent:'lean',area:'Bounds'},
  {id:'@1',kind:'statement',agent:'lead',area:'Bounds'},
  {id:'@5',kind:'definition',agent:'lean',area:'main'},
  {id:'@6',kind:'document',agent:'lead',area:'Documents'},
  {id:'@7',kind:'document',agent:'lead'},
  problem
];

test('areas and authors share a stable order and never merge named areas with kind folders',()=>{
  const areas=organize(shared);
  assert.deepEqual(areas.map(g=>g.name),['Objective','Bounds','Documents','main','Documents']);
  assert.equal(new Set(areas.map(g=>g.id)).size,5);
  assert.deepEqual(areas[1].rows.map(i=>i.id),['@1','@2','@4','@3']);
  assert.deepEqual(organize([...shared].reverse()),areas);
  const agents=organize(shared,'agent');
  assert.deepEqual(agents.map(g=>g.name),['Objective','lab','lead','lean']);
  assert.deepEqual(agents[1].rows.map(i=>i.id),['@4','@3']);
  assert.equal(agents.flatMap(g=>g.rows).length,shared.length);
});

test('statement labels use the workspace material count, excluding incidental references',()=>{
  const model=graph({root:'r',records:[
    {...problem,dependents:1},
    {id:'@1',kind:'proof',links:[{id:'r',rel:'proves'}]},
    {id:'@2',kind:'document',links:[{id:'r',rel:'cites'}]}
  ]});
  assert.equal(connections(model).near.get('r').size,2);
  assert.equal(dependentLabel(model.byId.get('r')),'1 dependent');
  assert.equal(dependentLabel({...problem,dependents:2}),'2 dependents');
  assert.equal(dependentLabel({...problem,dependents:0}),'');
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
    const {path,source:[x,y],tip:[u,v,angle]}=route(scene,edge);
    assert.match(path,/^M/);
    assert.doesNotMatch(path,/NaN|undefined|Infinity/);
    const from=scene.cards.get(edge.from),to=scene.cards.get(edge.to);
    assert.equal(Math.max(from.x-x,x-from.x-from.width,from.y-y,y-from.y-from.height),5);
    if(angle===90||angle===-90){
      assert.ok(u>to.x&&u<to.x+to.width);
      assert.equal(v,angle===90?to.y-5:to.y+to.height+5);
    }else{
      assert.ok(v>to.y&&v<to.y+to.height);
      assert.equal(u,angle===0?to.x-5:to.x+to.width+5);
    }
  }
}

test('arrows share a highlight with the shaft and point at distinct ports even for reciprocal links',()=>{
  const links=[['r','@1'],['@1','r'],['@2','r'],['@1','r']].map(([from,to],i)=>
    Object.freeze({from,to,labels:['references'],stale:i===3}));
  for(const width of [450,1000]){
    for(const scene of [workspaceMap(organize(shared),links,width),focusMap('r',links,width)]){
      checkScene(scene);
      const tips=scene.links.filter(l=>l.to==='r').map(l=>route(scene,l).tip.join(','));
      assert.equal(new Set(tips).size,3);
      const html=drawMap(scene,'@2',id=>({label:id,html:id}));
      const groups=html.match(/<g class="wire [^>]+>.*?<\/g>/g);
      assert.equal(groups.length,4);
      for(const g of groups)assert.match(g,/<path d="M[^"]+"\/><circle class="tail".*<path class="tip"/);
      assert.match(html,/wire stale/);
    }
  }
});

test('crowded maps include every neighbor and all components at narrow and wide sizes',()=>{
  const records=Array.from({length:85},(_,j)=>({
    id:'@'+(j+1),area:j%4?'Pairing':'Bounds',kind:'document',agent:'lab'+j%7,
    links:j===0?[{id:'@2',rel:'supports'},{id:'@3',rel:'input',stale:true}]:
      j%2?[{id:'@1',rel:'cites'},{id:'r',rel:'addresses'}]:[]
  }));
  const model=graph({root:'r',records:[...records,problem]});
  const {links,near}=connections(model);
  assert.equal(near.get('@1').size,43);
  for(const width of [440,520,655,720,1120,1600]){
    for(const by of ['area','agent']){
      const scene=workspaceMap(organize(model.items,by),links,width);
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
  const model=graph({records:[
    {id:'a',links:[{id:'b',rel:'uses',stale:true},{id:'b',rel:'inspired_by'},{id:'absent',rel:'uses'}]},
    {id:'b'}
  ]});
  const {links}=connections(model);
  const result=focusMap('a',links,900);
  assert.equal(result.links.length,2);
  assert.equal(result.cards.size,2);
  assert.notEqual(route(result,links[0]).path,route(result,links[1]).path);
  const filtered=workspaceMap(organize([model.byId.get('b')]),links,900);
  assert.equal(filtered.links.length,0);
  checkScene(filtered);
});

test('map headers, IDs and accessible names cannot inject HTML',()=>{
  const unsafe='"><img src=x>';
  const scene=workspaceMap(organize([{id:unsafe,area:unsafe},{id:'b'}]),
    [{from:unsafe,to:'b',stale:true}],900);
  const html=drawMap(scene,'b',()=>({html:'Safe',label:unsafe}));
  assert.doesNotMatch(html,/<img/);
  assert.match(html,/&lt;img/);
  assert.match(html,/wire stale/);
  assert.match(html,/aria-pressed="true"/);
});

test('only the selected map card receives the shared glass lens',()=>{
  const scene=workspaceMap(organize(shared),[],900);
  for(const id of ['r','@2','@4']){
    const html=drawMap(scene,id,()=>({html:'Record',label:'Open'}));
    const buttons=html.match(/<button\b.*?<\/button>/g);
    const selected=buttons.filter(card=>card.includes('data-slot="selection"'));
    assert.equal(selected.length,1);
    assert.ok(selected[0].includes('data-id="'+id+'" aria-pressed="true"'));
  }
});

test('a shared lemma feeds both branches above the final proof and objective',()=>{
  const nodes=['base','a','b','join','goal'].map(id=>({id,relation:id==='goal'?'Conclusion':''}));
  const edges=[{from:'base',to:'a'},{from:'base',to:'b'},{from:'a',to:'join'},
    {from:'b',to:'join'},{from:'join',to:'goal'}].map(e=>Object.freeze(e));
  for(const width of [320,660,1280]){
    const scene=proofMap(nodes,edges,width);
    checkScene(scene);
    assert.equal(scene.cards.size,5);
    assert.equal(scene.links.length,5);
    for(const {from,to} of scene.links){
      const a=scene.cards.get(from),b=scene.cards.get(to);
      assert.ok(a.y+a.height<b.y);
    }
    for(const id of ['base','join','goal']){
      const box=scene.cards.get(id);
      assert.equal(box.x+box.width/2,scene.width/2);
    }
    assert.equal(scene.cards.get('a').y,scene.cards.get('b').y);
    assert.notEqual(scene.links[2].end,scene.links[3].end);
    assert.deepEqual(proofMap([...nodes].reverse(),[...edges].reverse(),width).cards,scene.cards);
    const html=drawMap(scene,'join',(id,relation)=>({label:id,html:relation||id}));
    assert.match(html,/Conclusion/);
    assert.equal(html.match(/data-slot="selection"/g).length,1);
    assert.match(html,/data-id="join" aria-pressed="true"/);
  }
});

test('long proof edges bypass intervening cards and preserve link styles',()=>{
  const nodes=['first','middle','last'].map(id=>({id}));
  const edges=[{from:'first',to:'middle',declared:true},{from:'middle',to:'last',assumption:true},
    {from:'first',to:'last',stale:true}];
  const scene=proofMap(nodes,edges,500);
  checkScene(scene);
  const box=scene.cards.get('middle');
  const {path}=route(scene,scene.links[2]);
  // Only the vertical section spans the middle row.
  const [x,start,end]=path.match(/([\d.]+) ([\d.]+) V([\d.]+)/).slice(1).map(Number);
  assert.ok(start<box.y&&end>box.y+box.height);
  assert.ok(x>=0&&x<=scene.width&&(x<box.x||x>box.x+box.width));
  const html=drawMap(scene,'first',id=>({label:id,html:id}));
  assert.match(html,/wire active declared/);
  assert.match(html,/wire ordinary assumption/);
  assert.match(html,/wire stale/);
});

test('cycles, disconnected steps and absent endpoints do not invent proof cards',()=>{
  const nodes=['a','b','goal','isolated'].map(id=>({id}));
  const scene=proofMap(nodes,[{from:'a',to:'b'},{from:'b',to:'a'},{from:'a',to:'goal'},
    {from:'absent',to:'b'},{from:'a',to:'a'}],360);
  checkScene(scene);
  assert.equal(scene.cards.size,4);
  assert.equal(scene.links.length,3);
  assert.equal(scene.cards.get('a').y,scene.cards.get('b').y);
  assert.notEqual(route(scene,scene.links[0]).path,route(scene,scene.links[1]).path);
  checkScene(proofMap([],[],360));
});

test('deep proof chains are laid out without recursive traversal',()=>{
  const nodes=Array.from({length:4096},(_,i)=>({id:'@'+i}));
  const edges=nodes.slice(1).map(({id},i)=>({from:nodes[i].id,to:id}));
  const scene=proofMap(nodes,edges,800);
  assert.equal(scene.cards.size,nodes.length);
  assert.equal(scene.cards.get('@0').y,0);
  assert.equal(scene.cards.get('@4095').rank,0);
});

test('dense fans keep local arrows and Fit avoids thousands of hidden controls',()=>{
  const items=[problem,...Array.from({length:4999},(_,i)=>({id:'@'+i,kind:'proof',area:'Main'}))];
  const links=items.slice(1).map(({id})=>({from:id,to:'r'}));
  const scene=workspaceMap(organize(items),links,1200);
  const card=id=>({label:id,html:id});
  const initial=drawMap(scene,'r',card,mapWindow(scene,0,0,1200,750,1));
  assert.ok(initial.match(/class="wire /g).length<100);
  assert.match(initial,/data-from="@0" data-to="r"/);
  const panned=drawMap(scene,'@4998',card,mapWindow(scene,0,0,1200,750,1));
  assert.match(panned,/class="wire active" data-from="@4998" data-to="r"/);
  assert.ok(panned.match(/class="wire /g).length<100);
  const end=scene.cards.get('@4998');
  const bottom=drawMap(scene,'@4998',card,mapWindow(scene,0,-end.y,1200,750,1));
  assert.match(bottom,/data-from="@4998" data-to="r"/);
  const fit=mapWindow(scene,0,0,1200,750,750/scene.height);
  const overview=drawMap(scene,'@12',card,fit,'@4');
  assert.match(overview,/edges map-overview/);
  assert.equal(overview.match(/<button/g).length,4);
  assert.equal(overview.match(/data-slot="selection"/g).length,1);
  assert.equal(scene.links.length,4999);
});

test('large maps window cards and wires while preserving focus, selection and crossing edges',()=>{
  const nodes=Array.from({length:10000},(_,i)=>({id:'@'+i}));
  const edges=nodes.slice(1).map(({id},i)=>({from:nodes[i].id,to:id}));
  edges.push({from:'@100',to:'@9000',stale:true});
  const scene=proofMap(nodes,edges,800);
  const y=-scene.cards.get('@5000').y;
  const view=mapWindow(scene,0,y,800,600,1);
  assert.equal(mapWindow(scene,0,y-80,800,600,1,view),view);
  assert.notEqual(mapWindow(scene,0,y-900,800,600,1,view),view);
  const fit=mapWindow(scene,0,0,800,600,600/scene.height);
  assert.deepEqual(mapWindow(scene,0,y,800,600,1,fit),view);
  const html=drawMap(scene,'@2',id=>({label:id,html:id}),view,'@3');
  assert.ok(html.match(/<button/g).length<20);
  assert.ok(html.match(/class="wire /g).length<20);
  for(const id of ['@0','@2','@3','@5000','@9999'])assert.ok(html.includes('data-id="'+id+'"'));
  assert.equal(html.match(/data-slot="selection"/g).length,1);
  assert.match(html,/wire stale" data-from="@100" data-to="@9000"/);
  assert.match(html,/data-from="@5000" data-to="@5001".*class="tip"/);
  assert.doesNotMatch(html,/data-id="@100"|data-id="@9000"|data-from="@20"/);
  assert.equal(scene.cards.size,10000);
  assert.equal(scene.links.length,10000);
});

test('both branches of a diamond stay exact beside a dense fan',()=>{
  const items=[problem,...Array.from({length:600},(_,i)=>({id:'@'+i,kind:'proof',area:'Main'}))];
  const diamond=[{from:'@0',to:'@1'},{from:'@0',to:'@2'},{from:'@1',to:'r'},{from:'@2',to:'r'}];
  const links=diamond.concat(items.slice(4).map(({id})=>({from:id,to:'r'})));
  const scene=workspaceMap(organize(items),links,1200);
  const html=drawMap(scene,'@0',id=>({label:id,html:id}),mapWindow(scene,0,0,1200,750,1));
  for(const {from,to} of diamond)assert.ok(html.includes('data-from="'+from+'" data-to="'+to+'"'));
});
