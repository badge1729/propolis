// Keep the current document and one search page, never a second copy of the
// workspace. Request numbers survive project switches, including A → B → A.
export function reader(send){
  let serial=0,detail,search,timer,selector='';
  function open(item,pin){
    if(!item)return;
    // The current head might even be a different kind of document. A
    // pinned definition must never inherit that head's title or verdict.
    const historical=pin&&pin!==item.revision;
    if(historical)item={id:item.id,revision:pin,status:'pinned',isRoot:item.isRoot};
    if(pin)item={...item,pinnedRevision:true};
    const {id,revision,status,job}=item;
    const key=JSON.stringify([id,revision,status,job?.id,job?.status,item.stale,item.previouslyChecked]);
    if(detail?.key!==key){
      detail={key,request:++serial};
      send({type:'detail',selector,request:serial,id,revision,job:job?.id});
    }
    const row=detail.data;
    if(row===undefined)return {...item,loading:true};
    if(!row||row.id!==id||row.revision!==revision)return {...item,unavailable:true};
    // The proposition is assembled from the selected revision's exact pins.
    // It remains readable even when newer inputs invalidate the check.
    const {content,formal,proposition,modules,scope,witnessText}=row;
    const source={content,formal,proposition,modules,scope,witnessText};
    if(historical){
      const {title,kind,agent,area,tag,language,updated,links}=row;
      const result=kind==='program'?row.result:undefined;
      return {...item,...source,title,kind,agent,area,tag,language,updated,links,
        result,archived:!!result};
    }
    // A job can finish or be replaced between the frame and this read. Show
    // the immutable revision, but never attach another run's output or verdict.
    const changed=status!==row.status||job?.id!==row.job?.id||job?.status!==row.job?.status;
    // A busy verifier can temporarily leave us with a saved receipt.
    // Retry on the next snapshot, never during a render of this one.
    detail.changed=changed;
    const current=!changed&&!item.stale&&status!=='stale';
    const check=current&&(row.check?.revision==null||row.check.revision===revision)?row.check:undefined;
    return {...item,...source,check,changed,
      proofTrace:current?(row.proofTrace??check?.proofTrace):undefined,
      objectiveReview:current&&item.isRoot&&row.objectiveReview?.root===id?row.objectiveReview:undefined,
      result:current?row.result:undefined};
  }
  function find(query){
    if(query===search?.query)return search.data;
    clearTimeout(timer);
    search=undefined;
    if(!query)return null;
    schedule(query);
  }
  function schedule(query,data){
    const request=++serial;
    search={query,request,data,pending:true};
    timer=setTimeout(()=>{
      search.sent=true;
      send({type:'search',selector,request,query});
    },140);
  }
  function accept({request,data}){
    // Keep usable matches during a burst of edits. The renderer checks every
    // hit against the current revision and status before displaying it.
    if(search?.request===request&&search.pending){
      search.pending=false;
      search.data=data;
      if(search.dirty)schedule(search.query,data);
      return true;
    }
    if(detail?.request===request&&detail.data===undefined){
      detail.data=data;
      return true;
    }
    return false;
  }
  function refresh(reset=false,source=selector){
    reset=reset||source!==selector;
    selector=source;
    if(reset)find('');
    else if(search?.sent){
      if(search.pending)search.dirty=true;
      else schedule(search.query,search.data);
    }
    if(reset||detail?.data===null||detail?.changed)detail=undefined;
  }
  return {open,find,accept,refresh};
}
