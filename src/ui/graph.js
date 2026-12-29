const ok=new Set(['replayed','checked','certified','proved','refuted']);
const pending=new Set(['checking','running','pending','queued','starting']);
const problem=new Set(['failed','open','repair','error','stale','limited','interrupted','timeout','blocked','conflict','cancelled']);
const failed=new Set(['failed','repair','stale','error','blocked','conflict']);

export function stage(item){
  if(item.stale)return 'stale';
  return pending.has(item.status)&&pending.has(item.jobStage)?item.jobStage:item.status;
}
export const verified=status=>ok.has(status)||status==='completed';
export const inProgress=status=>pending.has(status);
export function mood(status){
  if(verified(status)||status==='finished')return 'green';
  if(pending.has(status)||status==='open'||status==='conditional')return 'gold';
  return failed.has(status)?'red':'';
}

export function diagnostics(item){
  const check=item.check??{},result=item.result??{};
  const messages=[result.error,result.warning,result.stderr,check.reason,check.error,item.reason];
  for(const group of [check.errors,check.gaps,check.warnings]){
    for(const row of Array.isArray(group)?group:[]){
      if(group===check.gaps&&check.goals?.includes(row?.text))continue;
      const at=[row?.source,row?.line&&'line '+row.line].filter(Boolean).join(' · ');
      messages.push((at?at+'\n':'')+(row?.text||row?.message||String(row)));
    }
  }
  return [...new Set(messages.filter(Boolean))].join('\n');
}

export function activitySummary(items){
  const counts=new Map(),attention=[],running=[];
  let checked=0;
  for(const item of items){
    if(item.agent)counts.set(item.agent,(counts.get(item.agent)??0)+1);
    if(item.stale||problem.has(item.status)||item.result?.warning)attention.push(item);
    else if(pending.has(item.status))running.push(item);
    else if(ok.has(item.status))checked++;
  }
  return {checked,running,attention,counts};
}

// A notebook mirrors an attempt's draft. Editing the attempt changes only
// one record, even when both appear in the new snapshot.
export function changedDocuments(previous,items){
  return items.filter(item=>{
    const old=previous.byId.get(item.id);
    if(!old||item.revision!==old.revision)return true;
    return item.kind!=='draft'&&item.content!==old.content;
  });
}

const date=value=>Date.parse(value)||0;
export function activityEvents(data,{items,byId}){
  const seen=new Set();
  const stream=(data.events??[]).map(e=>{
    const item=byId.get(e.file||e.id);
    if(item&&e.kind!=='job'&&e.at===item.updated)seen.add(item);
    // The event stores its historical title. Clicking it opens today's head.
    return {item,who:e.agent||item?.agent,at:e.at,status:e.status||e.type||'Updated',
      title:e.title||item?.title||e.reason};
  });
  for(const item of items)if(!seen.has(item)){
    stream.push({item,who:item.agent,at:item.updated,status:item.revision>1?'Updated':'Added',title:item.title});
  }
  return stream.reverse().sort((a,b)=>date(b.at)-date(a.at));
}

// The service and read-only observer both send propolis/2 projections.
// Rust resolves pin validity, proof authority and legacy imports before the
// renderer sees them. Never infer mathematical validity from revision numbers.
function documents(data){
  const byId=new Map();
  function add(item){
    if(item.stale||item.status==='stale'){
      item.stale=true;
      item.status='stale';
    }
    if(item.stale||item.check?.revision!=null&&item.check.revision!==item.revision)delete item.check;
    byId.set(item.id,item);
  }
  for(const item of data.items??[])add({...item});
  for(const book of data.notebooks??[]){
    add({...book,kind:'draft',title:book.title||book.goal,content:book.draft??'',prose:book.content});
  }
  return byId;
}

// Merge relations only at the same pin. A historical lead and a current
// requirement can reference the same record without invalidating each other.
function dependencies(items,byId){
  const inputs=new Map(),uses=new Map(items.map(i=>[i.id,[]]));
  for(const item of items){
    const refs=new Map(),sources=new Set();
    for(const {id,revision,rel,changed,stale:outdated} of item.from??[]){
      if(!id||id===item.id)continue;
      const stale=!!outdated||!byId.has(id);
      const key=JSON.stringify([id,revision,stale,!!changed]);
      const prior=refs.get(key);
      if(prior){
        if(rel)prior.rel=[prior.rel,rel].filter(Boolean).join(' · ');
      }else refs.set(key,{id,revision,rel,changed,stale});
      if(!stale)sources.add(id);
    }
    inputs.set(item.id,[...refs.values()]);
    for(const id of sources)uses.get(id).push(item.id);
  }
  return {inputs,uses};
}

// A proof of ¬P or Q → P must never be presented as establishing P.
function attachPropositions(items,byId){
  for(const proof of items){
    if(proof.type!=='proof'||proof.stale||!proof.conclusion||proof.conclusion.stale)continue;
    const goal=byId.get(proof.conclusion.id);
    const required=(proof.from??[]).filter(l=>l.rel==='requires').map(l=>!l.stale&&byId.get(l.id)?.research);
    if(!goal?.research||required.some(p=>!p))continue;
    const target=proof.conclusion.rel==='refutes'?'¬ (\n'+goal.research+'\n)':goal.research;
    proof.proposition=required.map(p=>'(\n'+p+'\n) →\n').join('')+target;
    if(goal.draftId===proof.id&&proof.proposition!==goal.research)goal.draftTarget=proof.proposition;
  }
}

export function graph(data){
  const byId=documents(data);
  const items=[...byId.values()].sort((a,b)=>date(b.updated)-date(a.updated)||(b.sequence??0)-(a.sequence??0));
  const {inputs,uses}=dependencies(items,byId);
  attachPropositions(items,byId);
  return {items,byId,inputs,uses,goals:items.filter(i=>i.kind==='draft')};
}
