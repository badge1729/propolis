import test from 'node:test';
import assert from 'node:assert/strict';
import {graph,statusGroup} from '../ui/graph.js';
import {initialMap,proofRoute} from '../ui/proof.js';
import {drawMap,proofMap} from '../ui/map.js';
import {reader} from '../ui/reader.js';

const pin=(id,rel)=>({root:'g',id,revision:1,version:1,rel});
function example(){
  const records=[
    {...pin('g'),kind:'statement',status:'replayed',proofs:['p']},
    {...pin('base'),kind:'definition',agent:'Ada'},
    {...pin('lemma'),kind:'statement'},
    {...pin('helper'),kind:'proof',links:[pin('lemma','proves'),pin('base','uses')]},
    {...pin('unused'),kind:'definition'},
    {...pin('notes'),kind:'document'},
    {...pin('p'),kind:'proof',status:'replayed',certified:true,name:'answer',
      links:[pin('g','proves'),pin('helper','uses'),pin('unused','uses'),pin('notes','related')],
      proofTrace:{complete:true,subject:pin('p'),target:pin('g','proves'),
        inputs:[pin('base'),pin('helper')],edges:[['p','helper'],['helper','base']]}}
  ];
  return graph({root:'g',records});
}
const paths=route=>route.links.map(({from,to})=>from+' → '+to).sort();

test('the map opens on the selected argument and keeps unrelated research visible',()=>{
  const index=example();
  for(const id of ['g','p','lemma','helper'])assert.equal(initialMap(index,id),'proof');
  for(const id of ['notes','unused'])assert.equal(initialMap(index,id),'workspace');
});

test('a receipt selects actual Lean references, even through an independently unchecked helper',()=>{
  const index=example(),route=proofRoute(index,'g','g');
  assert.deepEqual(paths(route),['base → helper','helper → p','p → g']);
  assert.equal(route.steps.get('helper').status,'Used by Lean');
  assert.equal(route.steps.get('p').status,'certified');
  assert.equal(route.steps.get('g').status,'proved');
  assert.equal(route.steps.has('unused'),false);
  assert.equal(route.steps.has('notes'),false);
  assert.equal(route.steps.has('lemma'),false);
  assert.deepEqual(route.near.get('helper'),new Set(['p','base']));
  assert.equal(index.inputs.get('p').length,4);
  const diagram=drawMap(proofMap(route.nodes,route.links,720),'p',id=>({label:id,html:id}));
  assert.match(diagram,/data-from="helper" data-to="p"/);
  assert.doesNotMatch(diagram,/declared|unused|notes/);
  assert.equal(diagram.match(/data-slot="selection"/g).length,1);
  index.route=route;
  const step=proofRoute(index,'g','helper','p');
  assert.equal(step.id,'helper');
  assert.equal(step.nodes,route.nodes);
  assert.equal(step.links,route.links);
  assert.notEqual(proofRoute(index,'g','helper').nodes,route.nodes);
});

test('a replay or a certificate for a revised statement leaves the original objective open',()=>{
  const index=example(),proof=index.byId.get('p'),objective=index.byId.get('g');
  delete objective.proofs;
  assert.equal(statusGroup(objective),'Open');
  assert.equal(proofRoute(index,'g','p').steps.get('g').status,'open');
  objective.status='refuted';
  assert.equal(statusGroup(objective),'Open');
  Object.assign(objective,{status:'open',proofs:[]});
  proof.certified=false;
  const replay=proofRoute(index,'g','p');
  assert.equal(replay.steps.get('g').status,'open');
  assert.equal(replay.steps.get('p').status,'replayed');
  assert.match(replay.caption,/Objective open/);
  objective.revised=true;
  proof.certified=true;
  const revised=proofRoute(index,'g','p');
  assert.equal(revised.steps.get('g').status,'open');
  assert.match(revised.caption,/Revised target/);
  assert.ok(revised.links.every(link=>!link.declared));
  Object.assign(objective,{status:'conflict',revised:false});
  assert.equal(proofRoute(index,'g','p').steps.get('g').status,'conflict');
});

test('opposing traces preserve the conflict on a non-root statement',()=>{
  const index=example(),lemma=index.byId.get('lemma');
  for(const [id,rel,status] of [['helper','proves','replayed'],['p','refutes','refuted']]){
    const target=pin('lemma',rel);
    Object.assign(index.byId.get(id),{status,links:[target],
      proofTrace:{subject:pin(id),target,inputs:[],edges:[],complete:true}});
    lemma.status=status;
    assert.equal(proofRoute(index,'g',id).steps.get('lemma').status,status);
  }
  lemma.status='conflict';
  for(const id of ['helper','p'])assert.equal(proofRoute(index,'g',id).steps.get('lemma').status,'conflict');
});

test('the map selects the decisive proof and never lends its verdict to another attempt',()=>{
  const index=example(),proof=index.byId.get('p');
  const other={...proof,id:'other',proofTrace:{...proof.proofTrace,
    subject:pin('other'),inputs:[],edges:[]}};
  index.byId.set(other.id,other);
  index.items.unshift(other);
  assert.equal(proofRoute(index,'g','g').proof.id,'p');
  assert.equal(proofRoute(index,'g','other').steps.get('g').status,'Target');
  index.byId.get('g').previouslyChecked=true;
  assert.equal(statusGroup(index.byId.get('g')),'Checked');
});

test('a selected proof stays in focus when exploring its helper or changing attempts',()=>{
  const index=example();
  const other={...pin('other'),kind:'proof',status:'running',links:[pin('g','refutes')]};
  index.byId.set(other.id,other);
  index.items.unshift(other);
  const route=proofRoute(index,'g','g');
  assert.equal(route.attemptIndex,0);
  assert.equal(route.attempts[1].id,'other');
  assert.equal(proofRoute(index,'g','helper',route.proof.id).goalId,'g');
  assert.equal(proofRoute(index,'g','helper').goalId,'lemma');
  const draft=proofRoute(index,'g','other');
  assert.equal(draft.attemptIndex,1);
  assert.equal(draft.steps.get('g').status,'Target');
  assert.match(draft.steps.get('other').relation,/Refutation/);
  assert.ok(draft.links.every(link=>link.declared));
});

test('an empty or partial Lean trace never falls back to all supplied inputs',()=>{
  const index=example();
  const trace=index.byId.get('p').proofTrace;
  trace.complete=false;
  assert.match(proofRoute(index,'g','p').caption,/Partial/);
  trace.inputs=[];
  trace.edges=[];
  trace.complete=true;
  const route=proofRoute(index,'g','p');
  assert.match(route.caption,/No local dependencies/);
  assert.deepEqual(paths(route),['p → g']);
});

test('assumptions and the direction of a conditional proof remain explicit',()=>{
  const index=example(),proof=index.byId.get('p');
  proof.links[0].rel=proof.proofTrace.target.rel='refutes';
  proof.links.push(pin('lemma','requires'));
  proof.proofTrace.requires=[pin('lemma','requires')];
  proof.status='conditional';
  const route=proofRoute(index,'g','p');
  assert.match(route.caption,/Conditional refutation/);
  assert.match(route.caption,/1 open assumption/);
  assert.equal(route.steps.get('lemma').status,'open');
  assert.ok(route.links.some(l=>l.from==='lemma'&&l.to==='p'&&l.assumption));
  assert.equal(route.steps.get('p').status,'conditional');
  assert.equal(route.steps.get('g').status,'conditional');
  proof.status='refuted';
  proof.links.pop();
  delete proof.proofTrace.requires;
  index.byId.get('g').status='refuted';
  const refutation=proofRoute(index,'g','p');
  assert.equal(refutation.steps.get('g').status,'refuted');
  assert.match(refutation.caption,/Certified refutation/);
});

test('a saved receipt is historical and a stale proof loses its verified paths',()=>{
  const index=example(),proof=index.byId.get('p');
  proof.previouslyChecked=true;
  proof.proofTrace.historical=true;
  proof.status='unchecked';
  const prior=proofRoute(index,'g','p');
  assert.match(prior.caption,/Earlier check/);
  assert.ok(prior.links.every(link=>link.historical));
  assert.equal(prior.steps.get('p').status,'Earlier check');
  proof.stale=true;
  proof.links[1].stale=true;
  const stale=proofRoute(index,'g','p');
  assert.equal(stale.steps.get('p').status,'stale');
  assert.ok(stale.links.every(link=>link.declared));
  assert.ok(stale.links.some(link=>link.from==='helper'&&link.stale));
  assert.equal(stale.steps.has('notes'),false);
});

test('a frozen dependency opens its immutable revision without borrowing the head',()=>{
  const index=example(),base=index.byId.get('base');
  Object.assign(base,{revision:3,version:2,title:'Newer claim',agent:'Alex',kind:'document'});
  const route=proofRoute(index,'g','base','p');
  const item=route.steps.get('base').item;
  assert.equal(item.revision,1);
  assert.equal(item.agent,undefined);
  assert.doesNotMatch(item.title,/Newer/);
  const sent=[],view=reader(message=>sent.push(message));
  view.open(base,item.revision);
  assert.equal(sent[0].revision,1);
  view.accept({request:sent[0].request,data:{id:'base',revision:1,title:'Original',agent:'Ada'}});
  assert.equal(view.open(base,item.revision).agent,'Ada');
});

test('missing, foreign, malformed or disconnected traces cannot draw solid references',()=>{
  for(const invalidate of [t=>{t.inputs[0].root='elsewhere'},t=>{t.subject.version++},
    t=>{t.edges.pop()},t=>{t.edges.push(['helper','p'])},t=>{t.target.id='lemma'},t=>{t.edges=[null]}]){
    const index=example();
    invalidate(index.byId.get('p').proofTrace);
    assert.ok(proofRoute(index,'g','p').links.every(link=>link.declared));
  }
  const index=example();
  delete index.byId.get('p').proofTrace;
  const route=proofRoute(index,'g','p');
  assert.match(route.caption,/Recheck/);
  assert.ok(route.links.every(link=>link.declared));
  assert.equal(route.steps.has('notes'),false);
});

test('a goal with no proof has no invented path from a different subgoal',()=>{
  const index=example();
  index.items=index.items.filter(i=>i.id!=='p');
  const route=proofRoute(index,'g','notes');
  assert.equal(route.id,'g');
  assert.equal(route.steps.get('g').status,'open');
  assert.deepEqual(route.nodes.map(s=>s.id),['g']);
  assert.equal(route.links.length,0);
  assert.match(route.caption,/No proof yet/);
  Object.assign(index.byId.get('g'),{status:'open',proofs:[],validation:'repair'});
  assert.equal(proofRoute(index,'g','notes').steps.get('g').status,'repair');
});

test('returning to a transitive input waits for its trace and respects a newer selection',()=>{
  const index=example(),proof=index.byId.get('p'),view=reader(()=>{});
  const {proofTrace}=proof;
  delete proof.proofTrace;
  index.byId.get('helper').revision=2; // Renamed after the proof pinned revision one.
  const route=id=>proofRoute(index,'g',id,'p',view.open);
  const pending=index.route=route('base');
  assert.equal(pending.id,'g');
  assert.equal(pending.selection,'base');
  const clicked=route('helper');
  assert.equal(clicked.selection,'helper');
  view.accept({request:1,data:{...proof,proofTrace}});
  assert.equal(route(pending.selection).id,'base');
  assert.equal(route(clicked.selection).id,'helper');
});

test('compact frames load only the selected trace and reject an older job',()=>{
  const index=example(),proof=index.byId.get('p'),sent=[];
  const expected=paths(proofRoute(index,'g','g'));
  const {proofTrace}=proof;
  delete proof.proofTrace;
  proof.job={id:'one',status:'finished'};
  const view=reader(m=>sent.push(m));
  const route=()=>proofRoute(index,'g','g','',view.open);
  assert.match(route().caption,/Loading/);
  assert.equal(sent.length,1);
  const data={...proof,check:{proofTrace}};
  view.accept({request:sent[0].request,data});
  index.route=route();
  assert.deepEqual(paths(index.route),expected);
  const step=proofRoute(index,'g','helper','p',view.open);
  assert.equal(step.nodes,index.route.nodes);
  assert.equal(step.links,index.route.links);
  proof.job={id:'two',status:'finished'};
  assert.match(route().caption,/Loading/);
  view.accept({request:sent[1].request,data});
  assert.notDeepEqual(paths(route()),expected);
});
