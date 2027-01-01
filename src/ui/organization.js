// The sidebar, objective and map share this grouping order. Named areas and
// fallback groups keep distinct IDs even when they have the same name.
const kinds=['statement','proof','definition','program','document'];
const rank=item=>kinds.indexOf(item.kind);
const collator=new Intl.Collator(undefined,{numeric:true,sensitivity:'base'});
const compare=(a,b)=>collator.compare(a,b)||(a<b?-1:a>b?1:0);
const normalize=label=>(label||'').trim().replace(/\s+/gu,' ');
export const workArea=i=>normalize(i.area);
const areaId=label=>'area:'+label.toLowerCase();
export function withinArea(label,filter){
  const name=normalize(label).toLowerCase(),parent=normalize(filter).toLowerCase();
  return !parent||name===parent||name.startsWith(parent+' / ');
}
export const dependentLabel=i=>i.kind==='statement'&&i.dependents?
  i.dependents+(i.dependents===1?' dependent':' dependents'):'';

// Some automatic titles already include the record handle.
export function sidebarTitle(item){
  const title=item.title||'';
  if(!title||title===item.id)return item.isRoot?'Objective':'Untitled';
  if(item.kind==='definition'&&title==='Lean declarations · '+item.id)return 'Lean declarations';
  if(item.kind==='program'&&title.endsWith(' experiment '+item.id))return title.slice(0,-item.id.length-1);
  return title;
}

function group(item,by){
  if(item.isRoot)return {id:'objective',name:'Objective',rank:0};
  if(by==='agent')return {id:'agent:'+(item.agent||''),name:item.agent||'Unattributed',rank:1};
  const name=workArea(item);
  if(name)return {id:areaId(name),name,rank:1};
  const kind=item.kind||'document';
  return {id:'kind:'+kind,name:kind[0].toUpperCase()+kind.slice(1)+'s',rank:rank(item)+2};
}
export function organize(items,by='area'){
  const groups=new Map();
  for(const item of items){
    const key=group(item,by);
    if(!groups.has(key.id))groups.set(key.id,{...key,rows:[]});
    groups.get(key.id).rows.push(item);
  }
  // Stable ordering prevents new evidence from moving existing records.
  for(const group of groups.values()){
    group.rows.sort((a,b)=>rank(a)-rank(b)||compare(a.id,b.id));
    if(group.id.startsWith('area:'))group.name=workArea(group.rows[0]);
  }
  return [...groups.values()].sort((a,b)=>a.rank-b.rank||compare(a.name,b.name));
}

// A path is only a view of the existing area string. Parent folders
// can have both their own documents and more specific subareas.
export function treeFor(groups){
  const roots=[],byId=new Map(),locations=new Map();
  for(const group of groups){
    const area=group.id.startsWith('area:');
    const parts=area?group.name.split(' / '):[group.name];
    // Preserve exceptionally deep paths in the label without indenting
    // beyond a narrow sidebar or recursing on arbitrary user input.
    if(parts.length>6)parts.splice(5,parts.length,parts.slice(5).join(' / '));
    let parent,path='';
    for(const name of parts){
      path=path?path+' / '+name:name;
      const id=area?areaId(path):group.id;
      if(!byId.has(id)){
        const node={id,name,path,parent,rows:[],children:[],count:0};
        byId.set(id,node);
        (parent?parent.children:roots).push(node);
      }
      parent=byId.get(id);
      parent.count+=group.rows.length;
    }
    parent.rows=group.rows;
    group.rows.forEach((item,offset)=>locations.set(item.id,{node:parent,offset}));
  }
  // Expand all opens the visible roots. Bound the number of branches
  // mounted together on broad trees without shortening document pages.
  const large=locations.size>80;
  const folderSize=large&&roots.length>12?12:pageSize;
  return {roots,byId,locations,large,folderSize};
}

export const pageSize=32;
export function page(rows,key,pages,size=pageSize){
  return pageAt(rows,key,pages.get(key),size);
}
export function pageAt(rows,key,index=0,size=pageSize){
  const total=rows.length,count=Math.ceil(total/size);
  const number=Math.max(0,Math.min(index,count-1));
  const pager=count>1?{key,number,count}:null;
  return {rows:rows.slice(number*size,(number+1)*size),total,pager};
}

// Following a link must work even when both its folder and the record
// itself are many pages away. Ordinary refreshes leave browsing alone.
export function revealItem(tree,id,expanded,pages){
  // Only keep a path open across selections when the user opened it.
  for(const [key,value] of expanded)if(value==='auto')expanded.delete(key);
  const location=tree.locations.get(id);
  if(!location)return;
  pages.set('rows:'+location.node.id,Math.floor(location.offset/pageSize));
  for(let node=location.node;node;node=node.parent){
    if(!expanded.get(node.id))expanded.set(node.id,'auto');
    const siblings=node.parent?.children??tree.roots;
    pages.set('groups:'+(node.parent?.id??''),Math.floor(siblings.indexOf(node)/tree.folderSize));
  }
}
