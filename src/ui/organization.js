// One grouping policy for the sidebar, objective and spatial overview. Keep
// named areas distinct even if they share a label with a fallback section.
const sections=[
  ['Conjecture','problem'],
  ['Handoffs','handoff'],
  ['Approaches','approach','construction'],
  ['Statements & proofs','statement','proof','argument'],
  ['Findings','observation','review'],
  ['Experiments','experiment','artifact'],
  ['Definitions & sources','definition','reference'],
  ['Notes','note']
];
const order=['problem','handoff','approach','statement','proof','argument','construction',
  'observation','review','definition','reference','note','experiment','artifact'];
const role=i=>i.type||({draft:'statement',lean:'definition',text:'note',artifact:'artifact'})[i.kind]||'experiment';
const rank=i=>order.indexOf(role(i))<0?order.length:order.indexOf(role(i));
const collator=new Intl.Collator(undefined,{numeric:true,sensitivity:'base'});
const compare=(a,b)=>collator.compare(a,b)||(a<b?-1:a>b?1:0);
export const workArea=i=>i.area?.trim()?i.area:'';

function group(item,by){
  if(role(item)==='problem')return {id:'objective',name:'Conjecture',rank:0};
  if(by==='agent')return {id:'agent:'+item.agent,name:item.agent||'Unattributed',rank:1};
  if(workArea(item))return {id:'area:'+item.area,name:item.area,rank:1};
  const section=sections.findIndex(([, ...roles])=>roles.includes(role(item)));
  const n=section<0?sections.length-1:section;
  return {id:'role:'+n,name:sections[n][0],rank:n+1};
}
export const groupId=(item,by)=>group(item,by).id;
export function organize(items,by='area'){
  const groups=new Map();
  for(const item of items){
    const key=group(item,by);
    if(!groups.has(key.id))groups.set(key.id,{...key,rows:[]});
    groups.get(key.id).rows.push(item);
  }
  // Stable order keeps a new or revised experiment from moving every folder.
  // Within a role, keep the newest summary first, then use the record number.
  for(const {rows} of groups.values())rows.sort((a,b)=>rank(a)-rank(b)||
    (role(a)==='handoff'?compare(b.updated||'',a.updated||''):0)||compare(a.id,b.id));
  return [...groups.values()].sort((a,b)=>a.rank-b.rank||compare(a.name,b.name));
}

// Older writers saved the opening line of code as the title. Preserve the
// stored text in the document and search, but give those rows usable labels.
export function displayTitle(item,byId){
  const title=item.title?.trim();
  if(['experiment','definition','proof'].includes(item.type)){
    const first=String(item.content??'').trimStart().split('\n',1)[0].trimEnd();
    if(!title||title===Array.from(first.slice(0,160)).slice(0,80).join('')){
      if(item.type==='definition')return 'Lean declarations · '+item.id;
      if(item.type==='experiment'){
        const name=({javascript:'JavaScript',python:'Python',shell:'Shell',rust:'Rust'})[item.kind];
        return (name?name+' experiment':'Experiment')+' '+item.id;
      }
      const target=byId.get(item.conclusion?.id);
      const prefix=item.conclusion?.rel==='refutes'?'Refutation attempt':'Proof attempt';
      return prefix+' · '+(target?.title||item.id);
    }
  }
  return title||item.content?.split('\n').find(line=>line.trim())?.slice(0,110)||item.id||'Untitled';
}
