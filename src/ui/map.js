// Draw actual snapshot references, including historical pins. A pair has
// one route per validity, even if several relations share the same target.
import {esc} from './content.js';
import {organize} from './organization.js';

export function connections({inputs,byId}){
  const links=[],near=new Map([...byId.keys()].map(id=>[id,new Set()]));
  for(const [from,pins] of inputs){
    const pairs=new Map();
    for(const pin of pins){
      if(!byId.has(pin.id)||pin.id===from)continue;
      const key=JSON.stringify([pin.id,!!pin.stale]);
      if(!pairs.has(key)){
        const edge={from,to:pin.id,stale:!!pin.stale,labels:[]};
        pairs.set(key,edge);
        links.push(edge);
        near.get(from).add(pin.id);
        near.get(pin.id).add(from);
      }
      const relation=(pin.rel||'references').replaceAll('_',' ');
      const label=relation+(pin.stale?' · stale':pin.changed?' · earlier revision':'');
      const labels=pairs.get(key).labels;
      if(!labels.includes(label))labels.push(label);
    }
  }
  return {links,near};
}

const cardHeight=108,gap=36;
function canvas(){
  return {cards:new Map(),headers:[],width:0,height:0,links:[]};
}
function place(scene,id,x,y,width,height=cardHeight){
  scene.cards.set(id,{x,y,width,height});
  scene.width=Math.max(scene.width,x+width);
  scene.height=Math.max(scene.height,y+height);
}

// The objective has its own row. Short groups pack into the shortest lane.
// Split large groups into consecutive runs so a long experiment log cannot
// force the rest of the workspace into a single, very tall column.
export function workspaceMap(items,root,by,links,viewport){
  const scene=canvas();
  const rows=items.filter(i=>i.id!==root);
  const columns=Math.min(Math.max(1,rows.length),Math.max(2,Math.min(5,Math.floor((viewport+gap)/244))));
  const width=Math.min(254,Math.max(210,Math.floor((viewport-40+gap)/columns)-gap));
  const span=columns*(width+gap)-gap;
  let start=0;
  if(items.some(i=>i.id===root)){
    const box=Math.min(392,Math.max(width,span));
    place(scene,root,(Math.max(box,span)-box)/2,0,box);
    scene.cards.get(root).objective=true;
    start=cardHeight+38;
  }
  scene.gutter=start-18;
  const lanes=Array(columns).fill(start);
  const size=Math.ceil(rows.length/columns);
  for(const group of organize(rows,by)){
    for(let offset=0;offset<group.rows.length;offset+=size){
      const lane=lanes.indexOf(Math.min(...lanes));
      const x=lane*(width+gap),y=lanes[lane];
      const slice=group.rows.slice(offset,offset+size);
      scene.headers.push({x,y,width,name:group.name,count:group.rows.length,continued:offset>0});
      lanes[lane]+=35;
      for(const item of slice){
        place(scene,item.id,x,lanes[lane],width);
        lanes[lane]+=cardHeight+14;
      }
      lanes[lane]+=10;
    }
  }
  scene.links=links.filter(l=>scene.cards.has(l.from)&&scene.cards.has(l.to));
  return scene;
}

// A cycle gets one card and both directed edges. Each neighbor shows the
// relationship from the snapshot instead of guessing it from its file type.
export function focusMap(id,links,viewport){
  const scene=canvas(),incoming=new Map(),outgoing=new Map();
  scene.links=links.filter(l=>l.from===id||l.to===id);
  for(const edge of scene.links){
    const list=edge.from===id?outgoing:incoming;
    const other=edge.from===id?edge.to:edge.from;
    if(!list.has(other))list.set(other,[]);
    list.get(other).push(...edge.labels.map(label=>(edge.from===id?'→ ':'← ')+label));
  }
  for(const [key,labels] of outgoing){
    if(incoming.has(key)){
      labels.push(...incoming.get(key));
      incoming.delete(key);
    }
  }
  const cols=1+Number(incoming.size>0)+Number(outgoing.size>0);
  const compact=cols===3&&viewport<655;
  const width=compact?Math.max(202,Math.min(250,(viewport-80)/2)):
    Math.min(266,Math.max(205,Math.floor((viewport-46-(cols-1)*58)/cols)));
  const step=width+(compact?36:58),height=cardHeight+24;
  const n=Math.max(1,incoming.size,outgoing.size);
  const center=35+(n*(height+16)-16)/2;
  function side(neighbors,x,name){
    if(!neighbors.size)return;
    let y=compact?cardHeight+74:center-(neighbors.size*(height+16)-16)/2;
    scene.headers.push({x,y:y-35,width,name,count:neighbors.size});
    for(const [key,labels] of neighbors){
      place(scene,key,x,y,width,height);
      scene.cards.get(key).relation=labels.join(' · ');
      y+=height+16;
    }
  }
  if(compact){
    place(scene,id,step/2,0,width);
    scene.cards.get(id).objective=true;
    scene.gutter=cardHeight+20;
    side(incoming,0,'Referenced by');
    side(outgoing,step,'References');
    return scene;
  }
  const x=incoming.size?step:0;
  place(scene,id,x,center-cardHeight/2,width);
  side(incoming,0,'Referenced by');
  side(outgoing,x+step,'References');
  return scene;
}

// Ports sit in the gutters, with long cross-column routes using a shared
// channel above the group headings. No route passes through a card.
export function route(scene,{from,to,stale}){
  const a=scene.cards.get(from),b=scene.cards.get(to);
  const offset=stale?9:0;
  if(a.objective||b.objective){
    const [root,item]=a.objective?[a,b]:[b,a];
    const left=item.x+item.width/2<scene.width/2;
    const x=left?item.x+item.width+15:item.x-15;
    const mid=root.x+root.width/2+offset,top=root.y+root.height;
    const y=item.y+item.height/2+offset,end=left?item.x+item.width:item.x;
    const k=left?1:-1;
    const path='M'+mid+' '+top+' V'+scene.gutter+' H'+x+' V'+(y-10)+' Q'+x+' '+y+' '+(end+5*k)+' '+y+' H'+end;
    return {path,reverse:!a.objective};
  }
  const right=a.x<b.x,same=a.x===b.x;
  const x=a.x+(right||same?a.width:0),u=b.x+(right?0:b.width);
  const y=a.y+a.height/2+offset,v=b.y+b.height/2+offset;
  if(same){
    const channel=x+22+offset;
    return {path:'M'+x+' '+y+' C'+channel+' '+y+' '+channel+' '+v+' '+u+' '+v};
  }
  const k=right?1:-1;
  if(Math.abs(x-u)<100){
    const bend=(u-x)*.52;
    return {path:'M'+x+' '+y+' C'+(x+bend)+' '+y+' '+(u-bend)+' '+v+' '+u+' '+v};
  }
  const channel=scene.gutter-offset;
  return {path:'M'+x+' '+y+' h'+16*k+' V'+channel+' H'+(u-16*k)+' V'+v+' H'+u};
}

function wires(scene,selected){
  const markers=['ordinary','active','stale'].map(name=>
    '<marker id="tip-'+name+'" orient="auto-start-reverse" refX="7" refY="4" markerWidth="8" markerHeight="8" markerUnits="userSpaceOnUse">'+
    '<path class="tip '+name+'" d="M0 0L8 4L0 8Z"/></marker>').join('');
  const paths=scene.links.map(edge=>{
    const {path,reverse}=route(scene,edge);
    const active=edge.from===selected||edge.to===selected;
    const color=edge.stale?'stale':active?'active':'ordinary';
    return '<path class="wire '+color+'" data-from="'+esc(edge.from)+'" data-to="'+esc(edge.to)+
      '" d="'+path+'" marker-'+(reverse?'start':'end')+'="url(#tip-'+color+')"/>';
  }).join('');
  return '<svg class="edges" aria-hidden="true" width="'+scene.width+'" height="'+scene.height+'"><defs>'+markers+'</defs>'+paths+'</svg>';
}

export function drawMap(scene,selected,card){
  const style=box=>'left:'+box.x+'px;top:'+box.y+'px;width:'+box.width+'px;';
  const headings=scene.headers.map(group=>{
    const label=group.name+(group.continued?' · continued':'');
    return '<div class="map-heading" style="'+style(group)+'"><span title="'+esc(label)+'">'+esc(label)+
      '</span><small>'+group.count+'</small></div>';
  }).join('');
  const cards=[...scene.cards].map(([id,box])=>{
    const {html,label}=card(id,box.relation);
    const lens=id===selected?'<span data-slot="selection" aria-hidden="true"></span>':'';
    return '<button type="button" class="node" style="'+style(box)+'height:'+box.height+
      'px" data-act="map-select" data-id="'+esc(id)+'" aria-pressed="'+(id===selected)+
      '" aria-label="'+esc(label)+'" title="'+esc(label)+'">'+lens+html+'</button>';
  }).join('');
  return wires(scene,selected)+headings+cards;
}
