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
    if(historical){
      const {title,kind,agent,area,tag,language,updated,links,content,formal,modules,scope,witness}=row;
      const result=kind==='program'?row.result:undefined;
      return {...item,title,kind,agent,area,tag,language,updated,links,content,formal,modules,scope,witness,
        result,archived:!!result};
    }
    // A job can finish or be replaced between the frame and this read. Show
    // the immutable revision, but never attach another run's output or verdict.
    const changed=status!==row.status||job?.id!==row.job?.id||job?.status!==row.job?.status;
    const current=!changed&&!item.stale&&status!=='stale';
    const {content,formal,modules,scope,witness}=row;
    const check=current&&(row.check?.revision==null||row.check.revision===revision)?row.check:undefined;
    return {...item,content,formal,modules,scope,witness,check,changed,
      proofTrace:current?(row.proofTrace??check?.proofTrace):undefined,
      proposition:current?row.proposition:undefined,
      result:current?row.result:undefined};
  }
  function find(query){
    if(query===search?.query)return search.data;
    clearTimeout(timer);
    search=undefined;
    if(!query)return null;
    const request=++serial;
    search={query,request};
    timer=setTimeout(()=>{
      search.sent=true;
      send({type:'search',selector,request,query});
    },140);
  }
  function accept({request,data}){
    // Coalesce any number of edits while waiting. Cached hits are only
    // complete for the frame in which the search was actually dispatched.
    if(search?.request===request&&search?.dirty){
      const {query}=search;
      search=undefined;
      find(query);
      return false;
    }
    for(const entry of [detail,search]){
      if(entry&&entry.request===request&&entry.data===undefined){
        entry.data=data;
        return true;
      }
    }
    return false;
  }
  function refresh(reset=false,source=selector){
    reset=reset||source!==selector;
    selector=source;
    if(reset||search?.data!==undefined)find('');
    else if(search?.sent)search.dirty=true;
    if(reset||detail?.data===null)detail=undefined;
  }
  return {open,find,accept,refresh};
}
