// A route belongs to one proof attempt. The workspace graph remains the
// source for research links, including helpers that Lean never referenced.
import {stage,verified} from './graph.js';

const target=proof=>proof?.links?.find(p=>p.rel==='proves'||p.rel==='refutes');
export function initialMap({items,byId},id){
  const item=byId.get(id);
  if(item?.kind==='proof')return 'proof';
  if(item?.kind==='statement'&&items.some(i=>i.kind==='proof'&&target(i)?.id===id))return 'proof';
  return 'workspace';
}
const checked=proof=>['replayed','refuted','conditional'].includes(stage(proof));
function priority(proof,decisive){
  if(stage(proof)==='stale')return 5;
  if(decisive.has(proof.id))return -1;
  if(checked(proof))return proof.status==='conditional'?2:proof.certified?0:1;
  return proof.previouslyChecked?3:4;
}

// The receipt lists inputs in assembly order and edges from the theorem
// backwards. Only an earlier, reachable input can be a local dependency.
function receipt({byId},root,proof){
  const trace=proof?.proofTrace;
  if(!trace||stage(proof)==='stale'||!(trace.historical?proof.previouslyChecked:checked(proof)))return;
  const {subject,inputs,edges,requires=[],target:goal}=trace;
  const valid=pin=>pin?.root===root&&Number.isSafeInteger(pin.revision)&&pin.revision>0&&
    pin.revision<=byId.get(pin.id)?.revision;
  if(!valid(subject)||subject.id!==proof.id||subject.version!==proof.version||
     !valid(goal)||goal.id!==target(proof)?.id||goal.rel!==target(proof)?.rel||
     !Array.isArray(requires)||!requires.every(valid)||!Array.isArray(inputs)||!Array.isArray(edges))return;
  const order=new Map();
  for(const input of inputs){
    if(!valid(input)||input.id===proof.id||order.has(input.id))return;
    order.set(input.id,order.size);
  }
  order.set(proof.id,order.size);
  const reached=new Set([proof.id]);
  for(const edge of edges){
    if(!Array.isArray(edge)||edge.length!==2)return;
    const [consumer,input]=edge;
    if(!reached.has(consumer)||!(order.get(input)<order.get(consumer)))return;
    reached.add(input);
  }
  if(reached.size===order.size)return trace;
}

export function proofRoute(index,root,selection,preferred,load){
  const {byId,items}=index;
  const selected=byId.get(selection);
  const requested=byId.get(preferred)||selected;
  const specific=requested?.kind==='proof'&&target(requested)?requested:null;
  const goalId=target(specific)?.id||(selected?.kind==='statement'?selection:root);
  const statement=byId.get(goalId);
  const objective=goalId===root?statement:null;
  const decisive=new Set(objective?.proofs);
  const prior=index.route?.goalId===goalId?index.route:null;
  const attempts=prior?.attempts??items.filter(i=>i.kind==='proof'&&target(i)?.id===goalId)
    .sort((a,b)=>priority(a,decisive)-priority(b,decisive));
  const proof=specific??attempts[0];
  const detail=proof&&!proof.proofTrace&&(checked(proof)||proof.previouslyChecked)?load?.(proof):null;
  // A new snapshot replaces the index. Within one snapshot, moving between
  // steps of the same loaded proof changes only the highlighted card.
  // The reader returns a new wrapper on each open, retaining the trace itself.
  if(prior&&prior.proof===proof&&prior.detail?.proofTrace===detail?.proofTrace&&
      prior.detail?.loading===detail?.loading&&prior.steps.has(selection)){
    return {...prior,id:selection,selection};
  }
  const trace=receipt(index,root,detail??proof);
  const goal=trace?.target||target(proof)||statement;
  const premises=trace?.requires??proof?.links?.filter(p=>p.rel==='requires')??[];
  const earlier=!!trace?.historical,stale=proof&&stage(proof)==='stale';
  const refutes=goal?.rel==='refutes',conditional=premises.length>0||proof?.status==='conditional';
  const role=refutes?'refutation':'proof';
  const steps=new Map(),near=new Map(),links=[];
  function add(pin,status,relation){
    const head=byId.get(pin?.id);
    if(!head||steps.has(pin.id))return;
    // Frozen definitions can legitimately outlive their working versions.
    // Never borrow the current author's name, title or verdict for an old pin.
    const prior=pin.revision&&pin.revision!==head.revision;
    const item=prior?{id:pin.id,revision:pin.revision,isRoot:head.isRoot,
      kind:pin.version===head.version?head.kind:undefined,
      title:'Pinned '+(head.isRoot?'objective':pin.id)+' · r'+pin.revision}:head;
    steps.set(pin.id,{id:pin.id,item,status,relation});
    near.set(pin.id,new Set());
  }
  function connect(from,to,label,flags={}){
    if(!steps.has(from)||!steps.has(to)||from===to||near.get(from).has(to))return;
    links.push({from,to,labels:[label],...flags});
    near.get(from).add(to);
    near.get(to).add(from);
  }
  // The statement carries the verdict across all attempts, including conflicts.
  // Only a decisive certificate can resolve the original objective.
  const goalStatus=statement&&stage(statement);
  let conclusion='Target';
  if(!proof)conclusion=goalStatus&&!verified(goalStatus)?goalStatus:'open';
  else if(earlier)conclusion='Earlier check';
  else if(trace&&conditional)conclusion='conditional';
  else if(trace&&goalStatus){
    const eligible=!objective||proof.certified&&decisive.has(proof.id);
    if(!verified(goalStatus)||eligible&&proof.status===statement.status)conclusion=goalStatus;
  }
  add(goal,conclusion);
  if(proof){
    const status=earlier?'Earlier check':trace&&proof.certified&&!conditional?'certified':stage(proof);
    add(trace?.subject||proof,status,(conditional?'Conditional '+role:refutes?'Refutation':'Proof')+' · '+(proof.name||proof.id));
    connect(proof.id,goal.id,refutes?'Refutes':'Proves',{declared:!trace,historical:earlier,stale:!!(stale||goal.stale)});
    for(const pin of premises){
      add(pin,'open','Assumption');
      connect(pin.id,proof.id,'Assumes',{assumption:true,stale:!!pin.stale});
    }
  }
  if(trace){
    for(const input of trace.inputs)add(input,earlier?'Earlier check':'Used by Lean');
    for(const [consumer,input] of trace.edges)connect(input,consumer,'Uses',{historical:earlier});
  }else{
    // Without replay, show only explicitly supplied sources. Never expand
    // a changed head as if it described the old revision's prerequisites.
    const pending=[...steps.keys()];
    for(const id of pending){
      const item=steps.get(id).item;
      for(const pin of item.links??[]){
        if(pin.rel!=='uses'||!byId.has(pin.id))continue;
        if(!steps.has(pin.id)){
          add(pin,pin.stale?'stale':'Declared');
          pending.push(pin.id);
        }
        connect(pin.id,id,'Declared input',{declared:true,stale:!!pin.stale});
      }
    }
  }
  let caption;
  if(!proof)caption='No proof yet · Select a proof or statement in the sidebar';
  else if(detail?.loading)caption='Loading Lean dependencies...';
  else if(!trace)caption=stale?'Inputs changed · Recheck this proof':
    checked(proof)||proof.previouslyChecked?'Declared inputs · Recheck to trace Lean dependencies':'Draft · Dashed lines show declared inputs';
  else{
    const verdict=earlier?'Earlier check':(conditional?'Conditional ':proof.certified?'Certified ':'Replayed ')+role;
    const scope=objective&&!earlier&&(objective.revised?'Revised target':conclusion==='open'?'Objective open':'');
    const count=trace.inputs.length;
    const dependencies=!trace.complete?'Partial Lean trace':count?count+' local '+(count===1?'dependency':'dependencies'):
      conditional?'':'No local dependencies';
    const assumptions=premises.length&&premises.length+' open '+(premises.length===1?'assumption':'assumptions');
    caption=[verdict,scope,dependencies,assumptions].filter(Boolean).join(' · ');
  }
  const id=steps.has(selection)?selection:steps.has(goalId)?goalId:proof?.id;
  // A pinned helper can hide a transitive input until its trace arrives.
  // Show a real card in the meantime without replacing the user's selection.
  return {id,selection:detail?.loading&&selected?selection:id,proof,detail,goalId,attempts,
    attemptIndex:attempts.indexOf(proof),steps,nodes:[...steps.values()],near,links,caption};
}
