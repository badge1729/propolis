// Run with Node's built-in test runner. The installed desktop uses WebView2.
import test from 'node:test';
import assert from 'node:assert/strict';
import {activitySummary,activityEvents,changedDocuments,diagnostics,graph,
  stage,mood,inProgress,verified} from '../ui/graph.js';
import {connections,focusMap,workspaceMap} from '../ui/map.js';
import {highlighter,searchFor} from '../ui/content.js';
import {reader} from '../ui/reader.js';
import {organize} from '../ui/organization.js';

test('proofs keep their own pins and point to the goal without changing it',()=>{
  const snapshot={format:'propolis/4',root:'root',records:[
    {id:'root',kind:'statement',title:'Conjecture',status:'proved',dependents:1},
    {id:'@1',revision:2,kind:'program',language:'python',status:'finished'},
    {id:'@2',revision:2,kind:'definition',status:'checked',
      links:[{id:'@1',revision:1,rel:'inspired_by',changed:true}]},
    {id:'@3',revision:1,kind:'proof',status:'replayed',
      links:[{id:'@2',revision:1,rel:'uses'},{id:'root',revision:1,rel:'proves'}]}
  ]};
  const current=graph(snapshot);
  assert.equal(current.inputs.get('@2')[0].rel,'inspired_by');
  assert.equal(current.inputs.get('@2')[0].changed,true);
  assert.equal(current.byId.get('@3').status,'replayed');
  assert.equal(current.byId.get('root').content,undefined);
  assert.equal(current.byId.get('root').isRoot,true);
  assert.deepEqual(current.uses.get('root'),['@3']);
  const overview=workspaceMap(organize(current.items),connections(current).links,960);
  assert.deepEqual(overview.links.map(l=>[l.from,l.to]).sort(),[['@2','@1'],['@3','@2'],['@3','root']]);
  assert.equal(activitySummary(current.items).checked,3);

  // The service is the sole judge of whether the goal still has a proof.
  snapshot.records[3].links[0].stale=true;
  snapshot.records[3].status='stale';
  snapshot.records[0].status='open';
  const changed=graph(snapshot);
  assert.equal(changed.byId.get('@3').status,'stale');
  assert.equal(changed.byId.get('root').status,'open');
  assert.deepEqual(changed.uses.get('@2'),[]);
});

test('cyclic research links and job diagnostics stay navigable',()=>{
  const data=graph({root:'p',records:[
    {id:'p',kind:'statement',title:'Find a construction',status:'open'},
    {id:'a',status:'saved',links:[{id:'b',rel:'related'}]},
    {id:'b',status:'saved',links:[{id:'a',rel:'supports'},{id:'a',rel:'extends'}]},
    {id:'job',status:'starting',kind:'program',language:'rust'},
    {id:'repair',status:'repair'}
  ]});
  assert.equal(data.goals[0].title,'Find a construction');
  assert.equal(data.inputs.get('b')[0].rel,'supports · extends');
  const local=focusMap('a',connections(data).links,800);
  assert.deepEqual([...local.cards.keys()],['a','b']);
  assert.equal(local.links.length,2);
  assert.deepEqual(activitySummary(data.items).running.map(i=>i.id),['job']);
  assert.equal(diagnostics({check:{errors:[{source:'a',line:2,text:'Missing definition'}]}}),'a · line 2\nMissing definition');
});

test('only the selected revision is read, with its own conditional or negated target',()=>{
  const calls=[],view=reader(q=>calls.push(q));
  const statement={id:'p',revision:1,kind:'statement',status:'open'};
  const proof={id:'a',revision:2,kind:'proof',status:'conditional',
    links:[{id:'p',rel:'refutes'},{id:'q',rel:'requires'}],job:{id:'j',status:'finished'}};
  assert.ok(view.open(proof).loading);
  assert.ok(view.open({...proof}).loading);
  assert.deepEqual(calls,[{type:'detail',selector:'',request:1,id:'a',revision:2,job:'j'}]);
  const proposition='(\nQ\n) →\n¬ (\nP\n)';
  const data={...proof,proposition,content:'exact h',check:{revision:2,status:'checked'}};
  assert.ok(view.accept({request:1,data}));
  assert.equal(view.open(proof).proposition,proposition);
  assert.equal(view.open(proof).check.status,'checked');
  assert.equal(proof.content,undefined);
  assert.equal(activitySummary([proof]).checked,0);
  assert.ok(view.open(statement).loading);
  assert.equal(view.accept({request:1,data}),false);
  assert.equal(view.open(statement).proposition,undefined);
});

test('late replies never cross selections, projects, runs or authority changes',()=>{
  const calls=[],view=reader(q=>calls.push(q));
  const item={id:'@1',revision:2,status:'replayed',job:{id:'a',status:'finished'}};
  const row={...item,content:'rfl',check:{revision:2,status:'checked'}};
  view.open(item);
  view.refresh(true);
  view.open(item);
  assert.equal(view.accept({request:1,data:row}),false);
  assert.ok(view.accept({request:2,data:{...row,revision:1}}));
  assert.ok(view.open(item).unavailable);
  const next={...item,job:{id:'b',status:'finished'}};
  view.open(next);
  assert.ok(view.accept({request:3,data:row}));
  assert.equal(view.open(next).content,'rfl');
  assert.equal(view.open(next).check,undefined);
  assert.equal(view.open(next).changed,true);
  const stale={...item,status:'stale',stale:true};
  view.open(stale);
  assert.ok(view.accept({request:4,data:{...row,status:'stale'}}));
  assert.equal(view.open(stale).check,undefined);
  view.open(item);
  assert.ok(view.accept({request:5,data:{...row,check:{revision:1}}}));
  assert.equal(view.open(item).check,undefined);
  assert.equal(calls.length,5);
});

test('a saved fallback retries once on the next frame and keeps the recovered receipt',()=>{
  const calls=[],view=reader(q=>calls.push(q));
  const proof={id:'@1',revision:2,status:'replayed',job:{id:'j',status:'finished'}};
  view.open(proof);
  view.accept({request:1,data:{...proof,status:'historical',content:'trivial'}});
  assert.ok(view.open(proof).changed);
  assert.equal(calls.length,1);
  view.refresh();
  assert.ok(view.open(proof).loading);
  view.accept({request:2,data:{...proof,check:{revision:2,status:'checked'}}});
  view.refresh();
  assert.equal(view.open(proof).check.status,'checked');
  assert.equal(calls.length,2);
});

test('the current objective keeps its review and old proofs keep their pinned statements only',()=>{
  const view=reader(()=>{});
  const root={id:'p',isRoot:true,kind:'statement',revision:2,status:'open'};
  const review={root:'p',opening:{title:'Parity'},acceptedRevision:2,changes:[]};
  view.open(root);
  view.accept({request:1,data:{...root,objectiveReview:review}});
  assert.equal(view.open(root).objectiveReview,review);
  const proof={id:'f',kind:'proof',status:'stale',stale:true,revision:2};
  const stored={...proof,check:{revision:2},proposition:'Even 6'};
  view.open(proof);
  view.accept({request:2,data:stored});
  assert.equal(view.open(proof).proposition,'Even 6');
  assert.equal(view.open(proof).check,undefined);
  view.open(proof,1);
  view.accept({request:3,data:{...stored,revision:1,proposition:'Even 4'}});
  assert.equal(view.open(proof,1).proposition,'Even 4');
  assert.equal(view.open(proof,1).check,undefined);
});

test('a counterexample retains its exact witness and scope without changing the statement verdict',()=>{
  const model=graph({root:'r',records:[
    {id:'r',kind:'statement',status:'open'},
    {id:'p',kind:'program',tag:'counterexample',revision:1,status:'finished',links:[{id:'r',rel:'input'}]}
  ]});
  const program=model.byId.get('p'),view=reader(()=>{});
  view.open(program);
  const witnessText='{"n":0,"values":[123456789012345678901234567890,false,"<value>"]}';
  view.accept({request:1,data:{...program,witnessText,scope:'0 ≤ n < 10',result:{output:'0'}}});
  const doc=view.open(program);
  assert.equal(doc.witnessText,witnessText);
  const next={...program,revision:2};
  view.open(next,1);
  view.accept({request:2,data:{...program,witnessText}});
  assert.equal(view.open(next,1).witnessText,witnessText);
  assert.equal(doc.scope,'0 ≤ n < 10');
  assert.equal(doc.result.output,'0');
  assert.equal(model.byId.get('r').status,'open');
  assert.equal(activitySummary(model.items).checked,0);
});

test('search waits for typing and invalidates a previous workspace query',async()=>{
  const calls=[],view=reader(q=>calls.push(q));
  view.find('in');
  view.find('invariant');
  view.refresh();
  await new Promise(resolve=>setTimeout(resolve,180));
  assert.deepEqual(calls,[{type:'search',selector:'',request:2,query:'invariant'}]);
  const page={hits:[{id:'@3',snippet:'Loop invariant'}]};
  assert.equal(view.accept({request:1,data:page}),false);
  assert.equal(view.accept({request:2,data:page}),true);
  assert.equal(view.find('invariant'),page);
  view.refresh(true);
  assert.equal(view.find('invariant'),undefined);
  view.find('');
  assert.equal(view.accept({request:3,data:page}),false);
});

test('code and workspace search escape source and arbitrary experiment output',()=>{
  const rust=highlighter('rust')('fn main() { println!("<img>"); }');
  assert.match(rust,/class="keyword">fn/);
  assert.match(rust,/&lt;img&gt;/);
  assert.doesNotMatch(rust,/<img>/);
  const hit=searchFor('witness')('Example','Experiment','<img> Witness found');
  assert.equal(hit.excerpt,'&lt;img&gt; <mark>Witness</mark> found');
});

test('a stale input does not hide a current reference to the same document',()=>{
  const hard={id:'def',revision:1,rel:'uses',stale:true};
  const soft={id:'def',revision:2,rel:'inspired_by'};
  for(const links of [[hard,soft],[soft,hard]]){
    const model=graph({records:[
      {id:'def',revision:2,kind:'definition'},
      {id:'attempt',kind:'proof',status:'stale',links}
    ]});
    const pins=model.inputs.get('attempt');
    assert.equal(pins.length,2);
    assert.equal(pins.find(p=>p.stale).revision,1);
    assert.equal(pins.find(p=>!p.stale).rel,'inspired_by');
    assert.deepEqual(model.uses.get('def'),['attempt']);
    assert.deepEqual(connections(model).links.filter(l=>!l.stale).map(l=>[l.from,l.to]),[['attempt','def']]);
  }
});

test('pins keep version and frozen validity when active references share a map edge',()=>{
  const model=graph({records:[
    {id:'n',revision:2,kind:'document'},
    {id:'o',kind:'document',links:[
      {id:'n',revision:1,version:1,rel:'uses',pinned:true},
      {id:'n',revision:1,version:1,rel:'cites',changed:true},
      {id:'n',revision:2,version:2,rel:'related'}
    ]}
  ]});
  assert.deepEqual(model.inputs.get('o').map(p=>p.version),[1,1,2]);
  assert.equal(model.inputs.get('o')[0].pinned,true);
  assert.deepEqual(model.uses.get('n'),['o']);
  assert.deepEqual(connections(model).links,[{from:'o',to:'n',stale:false,labels:['uses · pinned','cites · earlier revision','related']}]);
});

test('activity preserves historical titles and does not announce a read as an edit',()=>{
  const before='2026-12-27T08:48:10Z',now='2026-12-27T08:49:10Z';
  const previous=graph({records:[{id:'p',revision:1},{id:'a',revision:1,title:'Draft'}]});
  const snapshot={records:[{id:'p',revision:1,updated:before},{id:'a',revision:2,title:'Final',updated:now}],
    events:[
      {id:'a',revision:1,kind:'proof',title:'Draft',status:'create',updated:before},
      {id:'a',revision:2,kind:'proof',title:'Final',status:'edit',updated:now},
      {id:'a',revision:2,kind:'job',title:'Final',status:'queued',updated:now}
    ]};
  const current=graph(snapshot);
  assert.deepEqual(changedDocuments(previous,current.items).map(i=>i.id),['a']);
  const entries=activityEvents(snapshot,current).filter(e=>e.item?.id==='a');
  assert.deepEqual(entries.map(e=>e.title),['Final','Final','Draft']);
  assert.deepEqual(entries.map(e=>e.revision),[2,2,1]);
  assert.deepEqual(entries.map(e=>e.status),['queued','edit','create']);
});

test('job stage and proof verdict remain separate in desktop status badges',()=>{
  const job={job:{status:'starting'},status:'pending'};
  assert.equal(stage(job),'starting');
  assert.ok(inProgress(stage(job)));
  assert.equal(mood(stage(job)),'gold');
  assert.equal(stage({...job,stale:true}),'stale');
  assert.equal(mood('stale'),'red');
  assert.equal(stage({job:{status:'finished'},status:'conditional'}),'conditional');
  assert.equal(verified('conditional'),false);
  assert.equal(verified('finished'),false);
  assert.equal(verified('refuted'),true);
});
