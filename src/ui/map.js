// Draw actual snapshot references, including historical pins. A pair has
// one route per validity, even if several relations share the same target.
import {esc} from './content.js';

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
      const label=relation+(pin.stale?' · stale':pin.pinned?' · pinned':pin.changed?' · earlier revision':'');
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

// Fan out endpoints so a card with several references shows a distinct
// arrow for each, including reciprocal references and older revisions.
function spreadPorts(scene){
  const ports=new Map();
  scene.links=scene.links.map(link=>{
    const edge={...link};
    for(const side of ['start','end']){
      const box=scene.cards.get(side==='start'?edge.from:edge.to);
      const other=scene.cards.get(side==='start'?edge.to:edge.from);
      if(!ports.has(box))ports.set(box,[]);
      ports.get(box).push({edge,side,other});
    }
    return edge;
  });
  for(const [box,group] of ports){
    const step=Math.min(16,((box.objective?box.width:box.height)-36)/Math.max(1,group.length-1));
    group.sort(({other:a},{other:b})=>box.objective?a.x-b.x||a.y-b.y:a.y-b.y||a.x-b.x);
    group.forEach(({edge,side},i)=>edge[side]=step*(i-(group.length-1)/2));
  }
  return scene;
}

// The objective has its own row. Short groups pack into the shortest lane.
// Split large groups into consecutive runs so a long experiment log cannot
// force the rest of the workspace into a single, very tall column.
export function workspaceMap(groups,links,viewport){
  const scene=canvas();
  // The sidebar has already grouped and ordered the visible documents.
  const root=groups.find(g=>g.id==='objective')?.rows[0];
  const count=groups.reduce((n,g)=>n+g.rows.length,0)-(root?1:0);
  const columns=Math.min(Math.max(1,count),Math.max(2,Math.min(5,Math.floor((viewport+gap)/244))));
  const width=Math.min(254,Math.max(210,Math.floor((viewport-40+gap)/columns)-gap));
  const span=columns*(width+gap)-gap;
  let start=0;
  if(root){
    const box=Math.min(392,Math.max(width,span));
    place(scene,root.id,(Math.max(box,span)-box)/2,0,box);
    scene.cards.get(root.id).objective=true;
    start=cardHeight+38;
  }
  scene.gutter=start-18;
  const lanes=Array(columns).fill(start);
  const size=Math.ceil(count/columns);
  for(const group of groups){
    if(group.id==='objective')continue;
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
  return spreadPorts(scene);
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
    return spreadPorts(scene);
  }
  const x=incoming.size?step:0;
  place(scene,id,x,center-cardHeight/2,width);
  side(incoming,0,'Referenced by');
  side(outgoing,x+step,'References');
  return spreadPorts(scene);
}

const stepOrder=new Intl.Collator('en',{numeric:true});

// Work back from the conclusion. Each prerequisite gets one card, one row
// above its earliest consumer, even when several branches reuse it.
export function proofMap(nodes,edges,viewport){
  const scene=canvas();
  const steps=new Map(nodes.map(({id,relation})=>[id,{id,relation,incoming:[],outgoing:[],rank:0}]));
  for(const edge of edges){
    const a=steps.get(edge.from),b=steps.get(edge.to);
    if(!a||!b||a===b)continue;
    const link={...edge};
    scene.links.push(link);
    a.outgoing.push(link);
    b.incoming.push(link);
  }
  const queue=[],rows=[];
  for(const step of steps.values()){
    step.pending=step.outgoing.length;
    if(!step.pending)queue.push(step);
  }
  for(const step of queue){
    (rows[step.rank]??=[]).push(step);
    for(const edge of step.incoming){
      const parent=steps.get(edge.from);
      parent.rank=Math.max(parent.rank,step.rank+1);
      if(--parent.pending===0)queue.push(parent);
    }
  }
  // Retain unresolved cycles in a shared top row without inventing an order.
  const cyclic=[...steps.values()].filter(s=>s.pending);
  if(cyclic.length){
    for(const step of cyclic)step.rank=rows.length;
    rows.push(cyclic);
  }
  const columns=rows.reduce((n,row)=>Math.max(n,row.length),1);
  const width=Math.min(264,Math.max(204,Math.floor((viewport-48+gap)/columns)-gap));
  const span=columns*(width+gap)-gap;
  const margin=scene.links.some(e=>steps.get(e.from).rank>steps.get(e.to).rank+1)?26:0;
  // Order each row by the mean position of the rows it feeds to keep
  // independent branches together. No dependence on event arrival order.
  for(const row of rows){
    for(const s of row){
      s.order=s.outgoing.reduce((sum,e)=>sum+(steps.get(e.to).x??0),0)/(s.outgoing.length||1);
    }
    row.sort((a,b)=>a.order-b.order||stepOrder.compare(a.id,b.id));
    const left=margin+(columns-row.length)*(width+gap)/2;
    row.forEach((s,i)=>s.x=left+i*(width+gap));
  }
  let y=cyclic.length?46:0;
  for(const row of rows.reverse()){
    const height=cardHeight+(row.some(s=>s.relation)?24:0);
    for(const s of row){
      place(scene,s.id,s.x,y,width,height);
      Object.assign(scene.cards.get(s.id),{rank:s.rank,relation:s.relation});
      // Distribute arrowheads across the card in the same order as their sources.
      for(const key of ['from','to']){
        const links=key==='from'?s.incoming:s.outgoing;
        links.sort((a,b)=>steps.get(a[key]).x-steps.get(b[key]).x||stepOrder.compare(a[key],b[key]));
        links.forEach((edge,i)=>edge[key==='from'?'end':'start']=s.x+width*(.12+.76*(i+1)/(links.length+1)));
      }
    }
    y+=height+60;
  }
  scene.width=span+2*margin;
  return scene;
}

// Leave room at the end of a shaft for its arrowhead, including on
// steep curves and in the small gutters between workspace cards.
const clearance=5,headLength=8,shortSpan=100;
function proofRoute(scene,a,b,x=a.x+a.width/2,u=b.x+b.width/2){
  const y=a.rank===b.rank?a.y-clearance:a.y+a.height+clearance;
  const v=b.y-clearance-headLength;
  let path='M'+x+' '+y;
  if(a.rank===b.rank){
    const top=a.y-(x<u?27:40);
    path+=' V'+top+' H'+u+' V'+v;
  }else if(a.rank===b.rank+1){
    path+=' C'+x+' '+(y+24)+' '+u+' '+(v-24)+' '+u+' '+v;
  }else{
    // Long links turn between rows and bypass intervening cards.
    const inset=6+(a.rank+b.rank)%3*6;
    const side=x+u<scene.width?inset:scene.width-inset;
    path+=' C'+x+' '+(y+34)+' '+side+' '+(y+10)+' '+side+' '+(y+45)+
      ' V'+(v-37)+' C'+side+' '+(v-8)+' '+u+' '+(v-26)+' '+u+' '+v;
  }
  return {path,source:[x,y],tip:[u,v+headLength,90]};
}

// Long cross-column routes use a shared channel above the group headings.
// Keep reciprocal links and stale pins on separate ports.
export function route(scene,{from,to,stale,start,end}){
  const a=scene.cards.get(from),b=scene.cards.get(to);
  if(a.rank!=null)return proofRoute(scene,a,b,start,end);
  start??=stale?-12:0;
  end??=stale?12:0;
  if(a.objective||b.objective){
    const [root,item]=a.objective?[a,b]:[b,a];
    const k=item.x+item.width/2<scene.width/2?1:-1;
    const mid=root.x+root.width/2+(a.objective?start:end),top=root.y+root.height+clearance;
    const y=item.y+item.height/2+(a.objective?end:start);
    const side=item.x+(k>0?item.width:0),port=side+clearance*k,x=side+18*k;
    const path='M'+mid+' '+(top+(a.objective?0:headLength))+' V'+scene.gutter+' H'+x+
      ' V'+(y-5)+' Q'+x+' '+y+' '+(x-5*k)+' '+y+' H'+(port+(a.objective?headLength*k:0));
    return a.objective?{path,source:[mid,top],tip:[port,y,k>0?180:0]}:
      {path,source:[port,y],tip:[mid,top,-90]};
  }
  const same=a.x===b.x,k=a.x<=b.x?1:-1;
  const x=a.x+(k>0?a.width:0)+clearance*k;
  const dir=same?-1:k;
  const u=b.x+(dir>0?0:b.width)-(clearance+headLength)*dir;
  const y=a.y+a.height/2+start,v=b.y+b.height/2+end;
  let path='M'+x+' '+y;
  if(same){
    const channel=x+(stale?32:23);
    path+=' C'+channel+' '+y+' '+channel+' '+v+' '+u+' '+v;
  }else if(Math.abs(x-u)<shortSpan){
    const bend=(u-x)*.52;
    path+=' C'+(x+bend)+' '+y+' '+(u-bend)+' '+v+' '+u+' '+v;
  }else{
    const channel=scene.gutter-(stale?5:0);
    path+=' h'+12*k+' V'+channel+' H'+(u-5*k)+' V'+v+' H'+u;
  }
  return {path,source:[x,y],tip:[u+headLength*dir,v,dir>0?0:180]};
}

// Keep a half-screen buffer on each side so most pans only move the layer.
// Retire an oversized window after zooming back in from Fit.
export function mapWindow(scene,x,y,w,h,zoom,previous){
  if(scene.cards.size+scene.links.length<400)return;
  const left=-x/zoom,top=-y/zoom,width=w/zoom,height=h/zoom;
  const overview=zoom<.18&&scene.cards.size>400;
  if(previous&&previous.overview===overview&&left>=previous.left&&top>=previous.top&&
    left+width<=previous.right&&top+height<=previous.bottom&&
    previous.right-previous.left<=4*width&&previous.bottom-previous.top<=4*height)return previous;
  return {left:left-width/2,top:top-height/2,right:left+1.5*width,bottom:top+1.5*height,overview};
}

// Conservative bounds include bends and arrowheads. Both endpoints can be
// offscreen while the wire crosses the view via a shared gutter or side rail.
function crosses(scene,edge,view){
  const a=scene.cards.get(edge.from),b=scene.cards.get(edge.to);
  const gutter=Math.abs(a.x-b.x)>a.width+shortSpan?scene.gutter:undefined;
  if(Math.min(a.y,b.y,gutter??Infinity)>view.bottom+48||
    Math.max(a.y+a.height,b.y+b.height)<view.top-48)return false;
  if(a.rank!=null&&a.rank>b.rank+1)return true;
  return Math.min(a.x,b.x)<=view.right+48&&Math.max(a.x+a.width,b.x+b.width)>=view.left-48;
}

// Keep exact local links. In a dense fan the distant ends share a rail,
// so draw one representative per visible port direction and link kind.
function windowLinks(scene,view,visible,selected){
  if(!view)return scene.links;
  const links=scene.links.filter(edge=>crosses(scene,edge,view));
  if(links.length<=300)return links;
  const rails=new Set();
  return links.filter(edge=>{
    const a=scene.cards.get(edge.from),b=scene.cards.get(edge.to);
    // A selected card stays mounted outside the window. Preserve its exact
    // connection to a visible card even when other links share the rail.
    const from=edge.from===selected||visible(a),to=edge.to===selected||visible(b);
    if(from&&to)return true;
    const key=JSON.stringify([from&&edge.from,to&&edge.to,Math.sign(a.x-b.x),Math.sign(a.y-b.y),
      edge.stale,edge.assumption,edge.declared,edge.historical]);
    if(rails.has(key))return false;
    rails.add(key);
    return true;
  });
}

function wires(scene,selected,view,visible){
  // A path and its endpoints share a color even when the hovered card
  // differs from the selection. Fixed SVG marker fills cannot follow it.
  const links=windowLinks(scene,view,visible,selected);
  const paths=links.map(edge=>{
    const {path,source:[x,y],tip:[u,v,angle]}=route(scene,edge);
    const active=edge.from===selected||edge.to===selected;
    const color=edge.stale?'stale':active?'active':'ordinary';
    const style=(edge.declared?' declared':'')+(edge.assumption?' assumption':'')+(edge.historical?' historical':'');
    return '<g class="wire '+color+style+'" data-from="'+esc(edge.from)+'" data-to="'+esc(edge.to)+'">'+
      '<path d="'+path+'"/><circle class="tail" cx="'+x+'" cy="'+y+'" r="2.7"/>'+
      '<path class="tip" transform="translate('+u+' '+v+') rotate('+angle+')" d="M0 0L-12 6L-7 0L-12 -6Z"/></g>';
  }).join('');
  return '<svg class="edges" aria-hidden="true" width="'+scene.width+'" height="'+scene.height+'">'+paths+'</svg>';
}

export function drawMap(scene,selected,card,view,focused){
  const visible=box=>!view||box.x<=view.right&&box.x+box.width>=view.left&&
    box.y<=view.bottom&&box.y+(box.height??35)>=view.top;
  const style=box=>'left:'+box.x+'px;top:'+box.y+'px;width:'+box.width+'px;';
  const headings=view?.overview?'':scene.headers.filter(visible).map(group=>{
    const label=group.name+(group.continued?' · continued':'');
    return '<div class="map-heading" style="'+style(group)+'"><span title="'+esc(label)+'">'+esc(label)+
      '</span><small>'+group.count+'</small></div>';
  }).join('');
  const entries=[...scene.cards];
  // Keep both Tab entry points, the glass selection and keyboard focus.
  const mounted=view?entries.filter(([id,box],i)=>!i||i===entries.length-1||
    id===selected||id===focused||!view.overview&&visible(box)):entries;
  const cards=mounted.map(([id,box])=>{
    const {html,label}=card(id,box.relation);
    const lens=id===selected?'<span data-slot="selection" aria-hidden="true"></span>':'';
    return '<button type="button" class="node" style="'+style(box)+'height:'+box.height+
      'px" data-act="map-select" data-id="'+esc(id)+'" aria-pressed="'+(id===selected)+
      '" aria-label="'+esc(label)+'" title="'+esc(label)+'">'+lens+html+'</button>';
  }).join('');
  if(view?.overview){
    // At Fit, individual labels can be smaller than one pixel. Preserve the
    // actual layout in a single path until a click or keyboard focus zooms in.
    const path=entries.filter(([,box])=>visible(box)).map(([,b])=>
      'M'+b.x+' '+b.y+'h'+b.width+'v'+b.height+'h-'+b.width+'Z').join('');
    return '<svg class="edges map-overview" aria-hidden="true" width="'+scene.width+'" height="'+scene.height+
      '"><path fill="#66666c" d="'+path+'"/></svg>'+cards;
  }
  return wires(scene,selected,view,visible)+headings+cards;
}
