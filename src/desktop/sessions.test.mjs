import test from 'node:test';
import assert from 'node:assert/strict';
import {homeSessions,mergeDocument,workspaceSections,workspaceTransition} from '../ui/sessions.js';
import {reader} from '../ui/reader.js';
import {referenceButton,prose} from '../ui/content.js';

const auto={root:''};
test('home returns project-specific matches across active and saved sessions in update order',()=>{
  const catalog={sessions:[{selector:'a:r',project:'first',title:'Parity',updated:'2026-01-01'}],
    saved:[{selector:'b:r',agent:'Ada',title:'Parity',updated:'2026-01-02'}]};
  assert.deepEqual(homeSessions(catalog,' PARITY ').map(r=>r.selector),['b:r','a:r']);
  assert.equal(homeSessions(catalog,'ada')[0].selector,'b:r');
  assert.equal(homeSessions(catalog,'first')[0].active,true);
  assert.equal(homeSessions(catalog,'',true)[0].selector,'a:r');
  assert.equal(catalog.sessions[0].active,undefined);
});

test('returning from home retries pending detail and ignores the old reply',()=>{
  const calls=[],doc=reader(q=>calls.push(q)),item={id:'@1',revision:1};
  doc.open(item);
  doc.refresh(true);
  doc.open(item);
  assert.equal(calls.length,2);
  assert.equal(doc.accept({...calls[0],data:item}),false);
  assert.equal(doc.accept({...calls[1],data:item}),true);
});
const frame=(project,saved=false)=>({
  type:'state',root:'',selector:project+':goal',data:{root:'goal',saved}
});

test('the picker lists active sessions first and never invents a local session',()=>{
  const recent={selector:'a:goal',title:'Parity'},active={selector:'b:goal',title:'Parity'};
  assert.deepEqual(workspaceSections({}),[]);
  assert.deepEqual(workspaceSections({saved:[recent]}),[['Saved workspaces',[recent]]]);
  const sections=workspaceSections({sessions:[active],saved:[recent]});
  assert.deepEqual(sections,[['Active sessions',[active]],['Saved workspaces',[recent]]]);
});

test('automatic switches between project copies invalidate matching IDs and revisions',()=>{
  const calls=[],view=reader(q=>calls.push(q));
  const document={id:'@1',revision:1,status:'saved'};
  view.refresh(false,frame('a').selector);
  view.open(document);
  const change=workspaceTransition(frame('a'),frame('b'),auto);
  assert.ok(change.switched);
  view.refresh(change.refresh,frame('b').selector);
  view.open(document);
  assert.deepEqual(calls.map(call=>call.selector),['a:goal','b:goal']);
  assert.equal(view.accept({request:calls[0].request,data:{...document,content:'Wrong project'}}),false);
  assert.ok(view.accept({request:calls[1].request,data:{...document,content:'Right project'}}));
  assert.equal(view.open(document).content,'Right project');
});

test('an outstanding search cannot follow a project switch',async()=>{
  const calls=[],view=reader(q=>calls.push(q));
  view.refresh(false,'a:goal');
  view.find('old topic');
  view.refresh(false,'b:goal');
  view.find('new topic');
  await new Promise(resolve=>setTimeout(resolve,175));
  assert.deepEqual(calls,[{type:'search',selector:'b:goal',request:2,query:'new topic'}]);
});

test('a reply from before a burst of edits triggers one up-to-date search',async()=>{
  const calls=[],view=reader(q=>calls.push(q));
  view.refresh(false,'a:goal');
  const flush=()=>new Promise(resolve=>setTimeout(resolve,175));
  view.find('coefficient');
  await flush();
  for(let i=0;i<5;i++)view.refresh(false,'a:goal');
  assert.equal(view.accept({request:1,data:{hits:[],total:0}}),false);
  assert.equal(view.find('coefficient'),undefined);
  await flush();
  assert.deepEqual(calls.map(q=>q.request),[1,2]);
  const page={hits:[{id:'@2',revision:1,snippet:'Leading coefficient'}],total:1};
  assert.ok(view.accept({request:2,data:page}));
  assert.equal(view.find('coefficient'),page);
});

test('tested statements, stale evidence and prose open the recorded claim',()=>{
  const original={id:'@1',kind:'statement',revision:1,title:'All natural numbers',formal:'∀ n : Nat, n < n ^ 2'};
  const head={...original,revision:2,title:'Natural numbers above one',formal:'∀ n : Nat, 2 ≤ n → n < n ^ 2'};
  const link={id:'@1',rel:'input',revision:1,changed:true,stale:true};
  const related={id:'@1',rel:'related',revision:2};
  for(const html of [
    referenceButton(link,head,'small'),
    referenceButton(link,head,'reference outdated',name=>name),
    ...[[related,link],[link,related]].map(links=>prose('See @1',new Map([['@1',head]]),links))
  ]){
    assert.match(html,/data-act="pinned" data-id="@1" data-revision="1"/);
    assert.doesNotMatch(html,/Natural numbers above one/);
  }
  const calls=[],view=reader(q=>calls.push(q));
  view.open(head,link.revision);
  assert.equal(calls[0].revision,1);
  assert.ok(view.accept({request:1,data:original}));
  const selected=view.open(head,link.revision);
  assert.equal(selected.formal,original.formal);
  assert.ok(selected.pinnedRevision);
  assert.ok(view.open(head).loading);
  assert.equal(calls[1].revision,2);
});

test('an exact reference stays on the selected run across a rerun',()=>{
  const run={id:'@3',kind:'program',revision:1,status:'finished',job:{id:'first',status:'finished'}};
  const data={...run,result:{output:'n=1'}};
  const view=reader(()=>{});
  view.open(run,1);
  assert.ok(view.accept({request:1,data}));
  assert.equal(view.open(run,1).result.output,'n=1');
  const updated={...run,revision:2,job:{id:'second',status:'finished'}};
  view.open(updated,1);
  assert.ok(view.accept({request:2,data:{...data,status:'historical'}}));
  const selected=view.open(updated,1);
  assert.equal(selected.result.output,'n=1');
  assert.ok(selected.archived);
  assert.equal(selected.job,undefined);
  assert.equal(selected.status,'pinned');
});

test('a pinned definition opens its exact revision, independently of a restored prose head',()=>{
  const calls=[],view=reader(q=>calls.push(q));
  const head={id:'@1',revision:3,kind:'document',title:'Prose',status:'saved',content:'Define one'};
  const definition={id:'@1',revision:2,kind:'definition',title:'One',content:'def one := 1',
    links:[{id:'@2',revision:1,rel:'uses'}],status:'checked',check:{revision:2}};
  view.refresh(false,'a:goal');
  assert.ok(view.open(head,2).loading);
  assert.deepEqual(calls[0],{type:'detail',selector:'a:goal',id:'@1',revision:2,request:1,job:undefined});
  assert.ok(view.accept({request:1,data:definition}));
  const pinned=view.open({...head,revision:4},2);
  assert.equal(pinned.kind,'definition');
  assert.equal(pinned.title,'One');
  assert.equal(pinned.content,'def one := 1');
  assert.deepEqual(pinned.links,definition.links);
  assert.equal(pinned.status,'pinned');
  assert.equal(pinned.check,undefined);
  assert.equal(calls.length,1);
  assert.ok(view.open(head).loading);
  assert.equal(calls[1].revision,3);
  assert.ok(view.accept({request:2,data:head}));
  assert.equal(view.open(head).title,'Prose');
});

test('following the same investigation across restarts preserves navigation and reloads verification',()=>{
  const active=frame('a'),disk=frame('a',true);
  for(const [before,after] of [[active,disk],[disk,active]]){
    assert.deepEqual(workspaceTransition(before,after,auto),{switched:false,refresh:true});
  }
  const pinned={...active,root:active.selector};
  assert.deepEqual(workspaceTransition(active,pinned,{root:pinned.root}),{switched:false,refresh:false});
});

test('late frames cannot override a manual selection or a paused view',()=>{
  const first=frame('a'),second=frame('b');
  assert.equal(workspaceTransition(first,second,{root:first.selector}),undefined);
  assert.equal(workspaceTransition(first,second,{root:'',paused:true}),undefined);
  assert.deepEqual(workspaceTransition(first,second,auto),{switched:true,refresh:true});
});

test('document deltas require the exact live project, cursor and verifier',()=>{
  const base=frame('a'),next=frame('a');
  Object.assign(base.data,{records:[{id:'a',updated:'3'},{id:'b',updated:'1'}],events:[{seq:5}],pageGuard:'old'});
  Object.assign(next.data,{document:{id:'a',updated:'2'},events:[{seq:6}],since:5,baseGuard:'old',pageGuard:'new'});
  const data=mergeDocument(base,next);
  assert.deepEqual(data.records,[base.data.records[1],next.data.document]);
  assert.equal(data.updated,'2');
  assert.equal(data.pageGuard,'new');
  assert.equal(base.data.records[0].updated,'3');
  assert.equal(mergeDocument({...base,selector:'other'},next),undefined);
  for(const change of [{saved:true},{pageGuard:'other'},{events:[{seq:4}]}]){
    assert.equal(mergeDocument({...base,data:{...base.data,...change}},next),undefined);
  }
});
