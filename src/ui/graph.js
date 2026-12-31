const ok=new Set(['replayed','checked','certified','proved','refuted']);
const pending=new Set(['checking','running','pending','queued','starting']);
const problem=new Set(['failed','repair','error','stale','limited','interrupted','timeout','blocked','conflict','cancelled']);
const failed=new Set(['failed','repair','stale','error','blocked','conflict']);

export function stage(item){
  if(item.stale)return 'stale';
  if(problem.has(item.validation))return item.validation;
  // Older services reported ordinary replays without a list of decisive proofs.
  if(item.isRoot&&(item.status==='replayed'||item.status==='refuted')){
    if(item.revised||!item.proofs?.length)return 'open';
    return item.status==='replayed'?'proved':'refuted';
  }
  return pending.has(item.status)&&pending.has(item.job?.status)?item.job.status:item.status;
}
export const verified=status=>ok.has(status);
export const inProgress=status=>pending.has(status);
export function mood(status){
  if(verified(status)||status==='finished'||status==='completed')return 'green';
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

export function statusGroup(item){
  if(item.statusGroup)return item.statusGroup; // Older services only supply raw status.
  const status=stage(item);
  if(problem.has(status)||item.warning)return 'Needs attention';
  if(pending.has(status))return 'In progress';
  if(status==='open')return 'Open';
  if(ok.has(status))return 'Checked';
  if(item.previouslyChecked)return 'Earlier checks';
  if(status==='conditional')return 'Conditional';
  return 'Other';
}

const statementOrder=new Intl.Collator('en',{numeric:true});
export function activitySummary(items){
  const counts=new Map(),attention=[],running=[],open=[];
  let checked=0;
  for(const item of items){
    if(item.agent)counts.set(item.agent,(counts.get(item.agent)??0)+1);
    switch(statusGroup(item)){
      case 'Needs attention':attention.push(item);break;
      case 'In progress':running.push(item);break;
      case 'Open':if(!item.isRoot)open.push(item);break;
      case 'Checked':checked++;break;
    }
  }
  // Edits change activity order. Keep the picker in creation order.
  open.sort((a,b)=>statementOrder.compare(a.id,b.id));
  return {checked,running,attention,open,counts};
}

export function changedDocuments(previous,items){
  return items.filter(item=>{
    const old=previous.byId.get(item.id);
    return !old||old.revision!==item.revision;
  });
}

const date=value=>Date.parse(value)||0;
export function activityEvents(data,{items,byId}){
  const seen=new Set();
  const stream=(data.events??[]).map(e=>{
    const item=byId.get(e.id);
    if(item&&e.kind!=='job'&&e.updated===item.updated)seen.add(item);
    // The event belongs to a saved revision, even when that record has
    // since acquired a different title or kind.
    const historical=e.revision&&item&&e.revision!==item.revision;
    return {item,id:e.id,revision:e.revision,who:e.agent||(historical?null:item?.agent),
      at:e.updated,status:e.status||e.type||'Updated',
      title:e.title||(historical?e.id:item?.title)||e.reason};
  });
  for(const item of items)if(!seen.has(item)){
    stream.push({item,id:item.id,revision:item.revision,who:item.agent,at:item.updated,status:item.revision>1?'Updated':'Added',title:item.title});
  }
  return stream.reverse().sort((a,b)=>date(b.at)-date(a.at));
}

// Merge relations only at the same pin. A historical lead and a current
// requirement can reference the same record without invalidating each other.
function dependencies(items,byId){
  const inputs=new Map(),uses=new Map(items.map(i=>[i.id,[]]));
  for(const item of items){
    const refs=new Map(),sources=new Set();
    for(const pin of item.links??[]){
      const {id,revision,version,rel,changed,pinned,stale:outdated}=pin;
      if(!id||id===item.id)continue;
      const stale=!!outdated||!byId.has(id);
      const key=JSON.stringify([id,revision,version,stale,!!changed,!!pinned]);
      const prior=refs.get(key);
      if(prior){
        if(rel)prior.rel=[prior.rel,rel].filter(Boolean).join(' · ');
      }else refs.set(key,{...pin,stale});
      if(!stale)sources.add(id);
    }
    inputs.set(item.id,[...refs.values()]);
    for(const id of sources)uses.get(id).push(item.id);
  }
  return {inputs,uses};
}

export function graph(data){
  const items=data.records.map(row=>({...row,isRoot:row.id===data.root}));
  items.sort((a,b)=>date(b.updated)-date(a.updated)||(b.sequence??0)-(a.sequence??0));
  const byId=new Map(items.map(i=>[i.id,i]));
  const {inputs,uses}=dependencies(items,byId);
  return {items,byId,inputs,uses,goals:items.filter(i=>i.kind==='statement')};
}
