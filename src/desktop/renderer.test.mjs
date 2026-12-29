// Run with Node's built-in test runner. The installed desktop uses WebView2.
import test from 'node:test';
import assert from 'node:assert/strict';
import {activitySummary,activityEvents,changedDocuments,diagnostics,graph,
  stage,mood,inProgress,verified} from '../ui/graph.js';
import {connections,focusMap,workspaceMap} from '../ui/map.js';
import {highlighter,searchFor} from '../ui/content.js';

test('metadata edits and changing evidence do not withdraw a verified argument',()=>{
  const snapshot={
    format:'propolis/2',root:'root',
    notebooks:[{id:'root',type:'problem',goal:'Conjecture',status:'proved',research:'True',draft:'trivial',
      from:[{id:'@3',revision:1,rel:'proved_by'}]}],
    items:[
      {id:'@1',revision:2,type:'experiment',kind:'python',status:'finished'},
      {id:'@2',revision:2,type:'definition',kind:'lean',status:'checked',
        from:[{id:'@1',revision:1,rel:'inspired_by',changed:true}]},
      {id:'@3',revision:1,type:'proof',kind:'lean',status:'replayed',
        from:[{id:'@2',revision:1,rel:'uses'}]}]
  };
  const current=graph(snapshot);
  assert.equal(current.inputs.get('@2')[0].rel,'inspired_by');
  assert.equal(current.inputs.get('@2')[0].changed,true);
  assert.equal(current.byId.get('@3').status,'replayed');
  assert.equal(current.byId.get('root').content,'trivial');
  assert.equal(current.byId.get('root').status,'proved');
  const overview=workspaceMap(current.items,'root','area',connections(current).links,960);
  assert.deepEqual(overview.links.map(l=>[l.from,l.to]).sort(),[['@2','@1'],['@3','@2'],['root','@3']]);
  assert.equal(activitySummary(current.items).checked,3);

  // A changed formal input invalidates one proof. The runtime determines
  // whether the root has another complete proof or remains open.
  snapshot.items[2].from[0].stale=true;
  snapshot.items[2].stale=true;
  snapshot.notebooks[0].from[0].stale=true;
  snapshot.notebooks[0].status='open';
  const changed=graph(snapshot);
  assert.equal(changed.byId.get('@3').status,'stale');
  assert.equal(changed.byId.get('root').status,'open');
  assert.deepEqual(changed.uses.get('@2'),[]);
});

test('informal problems, cyclic research links and job diagnostics stay navigable',()=>{
  const data=graph({format:'propolis/2',root:'p',notebooks:[
    {id:'p',goal:'Find a construction',content:'A candidate should be finite.',status:'open'}
  ],items:[
    {id:'a',status:'saved',from:[{id:'b',rel:'related'}]},
    {id:'b',status:'saved',from:[{id:'a',rel:'supports'},{id:'a',rel:'extends'}]},
    {id:'job',status:'starting',kind:'rust'},
    {id:'repair',status:'repair',check:{errors:[{source:'a',line:2,text:'Missing definition'}]}}
  ]});
  assert.equal(data.goals[0].prose,'A candidate should be finite.');
  assert.equal(data.inputs.get('b')[0].rel,'supports · extends');
  const local=focusMap('a',connections(data).links,800);
  assert.deepEqual([...local.cards.keys()],['a','b']);
  assert.equal(local.links.length,2);
  assert.deepEqual(activitySummary(data.items).running.map(i=>i.id),['job']);
  assert.equal(diagnostics(data.byId.get('repair')),'a · line 2\nMissing definition');
});

test('conditional proofs and refutations expose their own target',()=>{
  const data=graph({format:'propolis/2',root:'p',notebooks:[
    {id:'p',goal:'Conjecture',research:'P',status:'open',draftId:'a'},
    {id:'q',goal:'Prerequisite',research:'Q',status:'open'}
  ],items:[
    {id:'a',type:'proof',status:'conditional',conclusion:{id:'p',rel:'refutes'},from:[{id:'q',rel:'requires'}]},
    {id:'b',type:'proof',status:'unchecked',conclusion:{id:'p',rel:'proves'}}
  ]});
  assert.equal(data.byId.get('p').research,'P');
  assert.equal(data.byId.get('p').draftTarget,'(\nQ\n) →\n¬ (\nP\n)');
  assert.equal(data.byId.get('a').proposition,data.byId.get('p').draftTarget);
  assert.equal(data.byId.get('b').proposition,'P');
  assert.equal(activitySummary(data.items).checked,0);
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
  for(const from of [[hard,soft],[soft,hard]]){
    const model=graph({format:'propolis/2',items:[
      {id:'def',revision:2,type:'definition'},
      {id:'attempt',type:'proof',status:'stale',from}
    ]});
    const pins=model.inputs.get('attempt');
    assert.equal(pins.length,2);
    assert.equal(pins.find(p=>p.stale).revision,1);
    assert.equal(pins.find(p=>!p.stale).rel,'inspired_by');
    assert.deepEqual(model.uses.get('def'),['attempt']);
    assert.deepEqual(connections(model).links.filter(l=>!l.stale).map(l=>[l.from,l.to]),[['attempt','def']]);
  }
});

test('two active references at distinct revisions share one map edge',()=>{
  const model=graph({format:'propolis/2',items:[
    {id:'n',revision:2,type:'note'},
    {id:'o',type:'observation',from:[
      {id:'n',revision:1,rel:'cites',changed:true},
      {id:'n',revision:2,rel:'related'}
    ]}
  ]});
  assert.deepEqual(model.inputs.get('o').map(p=>p.revision),[1,2]);
  assert.deepEqual(model.uses.get('n'),['o']);
  assert.deepEqual(connections(model).links,[{from:'o',to:'n',stale:false,labels:['cites · earlier revision','related']}]);
});

test('activity retains historical titles and distinguishes a proof edit from its mirrored draft',()=>{
  const before='2026-12-27T08:48:10Z',now='2026-12-27T08:49:10Z';
  const previous=graph({format:'propolis/2',notebooks:[{id:'p',revision:1,draft:'skip'}],
    items:[{id:'a',revision:1,title:'Draft',content:'skip'}]});
  const snapshot={format:'propolis/2',notebooks:[{id:'p',revision:1,draft:'rfl',updated:before}],
    items:[{id:'a',revision:2,title:'Final',content:'rfl',updated:now}],events:[
      {id:'a',kind:'proof',title:'Draft',status:'create',at:before},
      {id:'a',kind:'proof',title:'Final',status:'edit',at:now},
      {id:'a',kind:'job',title:'Final',status:'queued',at:now}
    ]};
  const current=graph(snapshot);
  assert.deepEqual(changedDocuments(previous,current.items).map(i=>i.id),['a']);
  const entries=activityEvents(snapshot,current).filter(e=>e.item?.id==='a');
  assert.deepEqual(entries.map(e=>e.title),['Final','Final','Draft']);
  assert.deepEqual(entries.map(e=>e.status),['queued','edit','create']);
});

test('job stage and proof verdict remain separate in desktop status badges',()=>{
  const job={jobStage:'starting',status:'pending'};
  assert.equal(stage(job),'starting');
  assert.ok(inProgress(stage(job)));
  assert.equal(mood(stage(job)),'gold');
  assert.equal(stage({...job,stale:true}),'stale');
  assert.equal(mood('stale'),'red');
  assert.equal(stage({jobStage:'finished',status:'conditional'}),'conditional');
  assert.equal(verified('conditional'),false);
  assert.equal(verified('finished'),false);
  assert.equal(verified('refuted'),true);
});

test('the renderer honors server pin validity and discards mismatched receipts without mutating the frame',()=>{
  const frame={format:'propolis/2',root:'r',notebooks:[
    {id:'r',revision:2,goal:'Parity',type:'problem',research:'True',check:{revision:1,status:'checked'}}
  ],items:[
    {id:'@1',type:'definition',revision:2,status:'stale',check:{revision:2,status:'checked'}},
    {id:'@2',type:'proof',status:'unchecked',conclusion:{id:'r',rel:'proves',stale:true},
      from:[{id:'@1',revision:1,rel:'uses',pinned:true}]}
  ]};
  const current=graph(frame);
  assert.equal(current.byId.get('r').check,undefined);
  assert.equal(current.byId.get('@1').check,undefined);
  assert.equal(current.byId.get('@2').proposition,undefined);
  assert.equal(current.inputs.get('@2')[0].stale,false);
  assert.deepEqual(current.uses.get('@1'),['@2']);
  assert.equal(frame.items[0].check.status,'checked');
});
