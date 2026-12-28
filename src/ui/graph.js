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
    if(item.synthetic)return false;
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
  for(const item of items)if(!seen.has(item)&&!item.synthetic){
    stream.push({item,who:item.agent,at:item.updated,status:item.revision>1?'Updated':'Added',title:item.title});
  }
  return stream.reverse().sort((a,b)=>date(b.at)-date(a.at));
}

function documents(data,projected){
  const byId=new Map();
  for(const item of data.items??[]){
    const receipt=item.check??data.checks?.[item.id];
    const check=receipt?.revision==null||receipt.revision===item.revision?receipt:undefined;
    const status=item.status||check?.status||item.result?.status||(item.executing?'running':'saved');
    byId.set(item.id,{...item,check,status:item.stale?'stale':status});
  }
  for(const book of data.notebooks??[]){
    const research=book.research||book.target;
    if(projected||research||book.draft){
      const check=book.check??data.checks?.[book.id];
      const imports=book.imports??[];
      const from=book.from??[...(book.definitions??[]),...(book.proofs??[]),...imports.filter(p=>p?.id)];
      byId.set(book.id,{...book,kind:'draft',title:book.goal||research?.split('\n')[0]||'Proof notebook',
        agent:book.agent||data.agent,content:book.draft??'',research,from,check,
        prose:book.content||book.body,
        imports:imports.filter(p=>typeof p==='string'),status:book.status||check?.status||'unchecked'});
    }
    for(const note of book.notes??[]){
      // A note number belongs to one notebook, not the entire project.
      const id=book.id===data.root?'#'+note.id:book.id+'#'+note.id;
      byId.set(id,{...note,id,kind:'text',agent:note.agent||book.agent||data.agent,
        content:note.text??note.content,status:note.stale?'stale':'saved'});
    }
  }
  return byId;
}

// One record can reference the same document both as a historical lead
// and as a required input. Merge only relations with identical pins.
function dependencies(items,byId,projected){
  const inputs=new Map(),users=new Map(items.map(i=>[i.id,[]]));
  const invalid=new Set();
  for(const item of items){
    const refs=new Map();
    for(const pin of item.from??[]){
      const id=typeof pin==='string'?pin:pin?.id;
      if(!id||id===item.id)continue;
      const source=byId.get(id),revision=pin.revision;
      const stale=!source||(projected?!!pin.stale:revision!=null&&revision!==source.revision);
      const key=JSON.stringify([id,revision,stale,!!pin.changed]);
      const prior=refs.get(key);
      if(prior){
        if(pin.rel)prior.rel=[prior.rel,pin.rel].filter(Boolean).join(' · ');
        continue;
      }
      const ref={id,revision,stale,rel:pin.rel,changed:pin.changed};
      refs.set(key,ref);
      if(stale){
        if(!projected)invalid.add(item.id);
      }else users.get(id).push({id:item.id,ref});
    }
    inputs.set(item.id,[...refs.values()]);
    if(item.stale||item.status==='stale')invalid.add(item.id);
  }
  // Notebooks and area entries can arrive in either order. Invalidate their
  // dependents once, without coloring other current inputs as outdated.
  for(const id of invalid){
    const item=byId.get(id);
    item.stale=true;
    item.status='stale';
    delete item.check;
    if(projected)continue;
    for(const user of users.get(id)){
      user.ref.stale=true;
      invalid.add(user.id);
    }
  }
  const uses=new Map();
  for(const [id,rows] of users){
    uses.set(id,[...new Set(rows.filter(r=>!r.ref.stale).map(r=>r.id))]);
  }
  return {inputs,uses};
}

// A proof of ¬P or Q → P must never be presented as establishing P.
function attachPropositions(items,byId){
  for(const proof of items){
    if(proof.type!=='proof'||proof.stale||!proof.conclusion)continue;
    const goal=byId.get(proof.conclusion.id);
    const required=(proof.from??[]).filter(l=>l.rel==='requires').map(l=>byId.get(l.id)?.research);
    if(!goal?.research||required.some(p=>!p))continue;
    const target=proof.conclusion.rel==='refutes'?'¬ (\n'+goal.research+'\n)':goal.research;
    proof.proposition=required.map(p=>'(\n'+p+'\n) →\n').join('')+target;
    if(goal.draftId===proof.id&&proof.proposition!==goal.research)goal.draftTarget=proof.proposition;
  }
}

export function graph(data){
  const projected=data.format==='propolis/2';
  const byId=documents(data,projected);
  const items=[...byId.values()].sort((a,b)=>date(b.updated)-date(a.updated)||(b.sequence??0)-(a.sequence??0));
  const {inputs,uses}=dependencies(items,byId,projected);
  attachPropositions(items,byId);
  return {items,byId,inputs,uses,goals:items.filter(i=>i.kind==='draft')};
}
