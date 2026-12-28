import {graph,diagnostics,activitySummary,activityEvents,changedDocuments,
  stage,mood} from './graph.js';
import {organize,groupId,displayTitle,workArea} from './organization.js';
import {connections as mapConnections} from './map.js';
import {mapViewport} from './viewport.js';
import {mountControls,followSelection,transitionPane} from './controls.js';

import {setupPanels,setupHints} from './panels.js';
import {esc,searchFor,highlighter,prose} from './content.js';

const $=selector=>document.querySelector(selector);
const paths={
  sidebar:'M3 4h18v16H3zM10 4v16',
  panel:'M3 4h18v16H3zM14 4v16',
  agent:'M16 8a4 4 0 11-8 0 4 4 0 118 0M4 20a8 6.5 0 0116 0',
  agents:'M13 8a3.5 3.5 0 11-7 0 3.5 3.5 0 117 0M2 19a7 5.5 0 0115 0M16 5a3 3 0 010 6M18 14q4 1 4 5',
  wrap:'M4 6h16M4 12h13a3 3 0 010 6h-5m3-3-3 3 3 3M4 18h4',
  doc:'M5 3.5h14v17H5zM9 9h6M9 13h5',
  arrow:'M5 12h14M13 6l6 6-6 6',
  layers:'M3 8l9-5 9 5-9 5zM3 12l9 5 9-5M3 16l9 5 9-5',
  fold:'M5 9l7-6 7 6M5 15l7 6 7-6',
  open:'M21 12a9 9 0 11-18 0 9 9 0 1118 0M14.4 12a2.4 2.4 0 11-4.8 0 2.4 2.4 0 114.8 0',
  history:'M3 10a9 9 0 11.7 6M3 4v6h6m3-3v5l3 2',
  workspace:'M8 3h8v5H8zM3 16h7v5H3zM14 16h7v5h-7zM12 8v4M6.5 16v-4h11v4',
  activity:'M3 5v5h5M3.5 10A9 9 0 112.9 15M12 7v5l3 2',
  target:'M21 12a9 9 0 11-18 0 9 9 0 1118 0M16 12a4 4 0 11-8 0 4 4 0 118 0',
  verified:'M21 12a9 9 0 11-18 0 9 9 0 1118 0M8 12l2.7 2.7L16 9',
  fit:'M3 9V4h5M16 4h5v5M21 15v5h-5M3 15v5h5',
  plus:'M5 12h14M12 5v14',minus:'M5 12h14',
  left:'M14 5l-7 7 7 7',
  map:'M10 6a3 3 0 11-6 0 3 3 0 116 0M20 11a3 3 0 11-6 0 3 3 0 116 0M10 18a3 3 0 11-6 0 3 3 0 116 0M9.6 7.5l4.5 2.3m.5 3L9.4 16',
  down:'M6 9l6 6 6-6',right:'M9 6l6 6-6 6',up:'M6 15l6-6 6 6',
  expand:'M7 4h13v13M20 4L4 20',
  close:'M6 6l12 12M18 6L6 18',check:'M4 12l5 5L20 6',
  settings:'M10 2.7h4l.8 2.5 2.3 1.3 2.6-.5 2 3.5-1.8 2v2l1.7 1.7-2 3.4-2.5-.5-2.4 1.4-.7 2.1h-4l-.7-2.1-2.4-1.4-2.5.5-2-3.4L4 13.4v-2L2.3 9.5l2-3.5 2.6.5 2.3-1.3ZM15.4 12a3.4 3.4 0 11-6.8 0 3.4 3.4 0 116.8 0',
  file:'M5 2.5h9L19.5 8v13.5H5zM14 3v5h5M9 12h6m-6 4h4',
  text:'M5 3h14v13l-5 5H5zM14 21v-5h5M9 8h6m-6 4h4',
  code:'M8 7l-5 5 5 5M16 7l5 5-5 5M14 4l-4 16',
  search:'M17.6 10.6a7 7 0 11-14 0 7 7 0 1114 0ZM16 16l5 5',
  filter:'M3 7h10m4 0h4M3 17h4m4 0h10M17 7a2 2 0 11-4 0 2 2 0 114 0ZM11 17a2 2 0 11-4 0 2 2 0 114 0Z',
  copy:'M9 9h11v12H9zM15 6V3H4v12h2',
  stack:'M2 8l10-5 10 5-10 5zM2 12l10 5 10-5M2 16l10 5 10-5',
  folder:'M3 5h7l2 3h9v11H3z', info:'M21 12a9 9 0 11-18 0 9 9 0 1118 0M12 11v5m0-9v.5',
  sort:'M8 4v16m-4-4 4 4 4-4m4 4V4m-4 4 4-4 4 4',
};
function icon(name,n=18){
  return `<svg class="icon" width="${n}" height="${n}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.75" aria-hidden="true"><path d="${paths[name]}"/></svg>`;
}
function button(action,caption,label,kind='plain',id=''){
  return `<button type="button" class="${kind}" data-act="${action}" data-id="${esc(id)}" title="${esc(label)}" aria-label="${esc(label)}">${caption}</button>`;
}
const slot=(name,id='')=>`<span data-slot="${name}" data-id="${esc(id)}"></span>`;

const get=(name,initial='')=>{try{return localStorage.getItem('propolis-'+name)??initial}catch{return initial}};
function set(name,value){try{localStorage.setItem('propolis-'+name,value)}catch{}}
const state={root:'',goal:'',links:false,inspect:'',agent:'',area:'',type:'',groupBy:get('grouping')==='agent'?'agent':'area',mode:'document',paused:false,
  left:get('left')!=='0',right:get('right')!=='0',wrap:get('wrap')!=='0',
  contrast:get('contrast')==='1',seconds:get('seconds')==='1',reverse:false};
const view=mapViewport(paintControls);
const closedGroups=new Set(),past=[],future=[];
let data,info,items=[],goals=[],agents=[],index,online=true,selected,drawer,paneHistory=[];
const host=window.chrome?.webview;
const controls=mountControls($('#controls'),{
  paths,matches,
  toggle(key,value){
    state[key]=value;
    set(key,value?'1':'0');
    render();
  },
  changeView(mode){
    const id=mode==='map'&&!matching(index.byId.get(chosen())||{})?items.find(matching)?.id:chosen();
    navigate(id,mode);
  },
  changeGrouping(groupBy){
    state.groupBy=groupBy;
    set('grouping',groupBy);
    closedGroups.clear();
    render();
    $('.tree .selected')?.scrollIntoView({block:'nearest'});
  },
  changeMap(mode){
    navigate(chosen(),'map',true,undefined,{links:mode==='links'});
  },
  follow(live){
    state.paused=!live;
    host.postMessage(live?{type:'observe',root:state.root}:{type:'pause'});
    render();
  }
});
const sizePanels=setupPanels($('#app'),state,get,set);
const hideHint=setupHints($('#hint'),controls.showHint);
const agentName=a=>!a?'Unknown':/^[0-9a-f]{8}$/.test(a)?(a===data.agent?'Lead':String(a).slice(0,6)):String(a);
const itemName=i=>i?displayTitle(i,index.byId):'Untitled';
const recordId=i=>/^[@#]/.test(i.id)?i.id:'';
const tagName=i=>i.tag?.replaceAll('_',' ')||'';
const labels={problem:'Problem',statement:'Statement',definition:'Definition',argument:'Argument',
  proof:'Proof',observation:'Observation',approach:'Approach',construction:'Construction',
  reference:'Reference',review:'Review',handoff:'Handoff',note:'Note'};
const kind=i=>labels[i.type]||({lean:'Lean',text:'Note',artifact:'Artifact',python:'Python',javascript:'JavaScript',shell:'Shell',rust:'Rust',draft:'Notebook',goal:'Goal'})[i.kind]||'Item';
const statusName=s=>({unchecked:'Unchecked',error:'Error',finished:'Finished',completed:'Completed',replayed:'Replayed',checked:'Checked',interrupted:'Unfinished',timeout:'Timed out',queued:'Queued',checking:'Checking',saved:'Saved',open:'Open',pending:'Pending',repair:'Repair',failed:'Failed',limited:'Limited',running:'Running',stale:'Stale',exploring:'Exploring',starting:'Starting',cancelled:'Cancelled',certified:'Certified',proved:'Proved',refuted:'Refuted',conditional:'Conditional',blocked:'Blocked',draft:'Draft',conflict:'Conflict',superseded:'Superseded'})[s]||s||'Saved';
const time=at=>!at||isNaN(Date.parse(at))?'—':new Date(at).toLocaleTimeString('en-GB',{hour:'2-digit',minute:'2-digit',...(state.seconds?{second:'2-digit'}:{})});
const date=at=>!at||isNaN(Date.parse(at))?'':new Date(at).toLocaleDateString(undefined,{month:'short',day:'numeric',year:'numeric'});
function chip(s){
  return `<span class="chip ${mood(s)}"><i></i>${esc(statusName(s))}</span>`;
}
function avatar(a){
  const h=Math.max(agents.indexOf(a),0)%6;
  return `<span title="${esc(agentName(a))}" aria-hidden="true" class="avatar a${h}">${esc(agentName(a)[0].toUpperCase())}</span>`;
}
function fileIcon(i){
  if(i.kind==='lean')return '<span class="forall" aria-hidden="true">∀</span>';
  return icon(({goal:'target',text:'text',draft:'file',artifact:'stack'})[i.kind]||'code',16);
}
const list=xs=>xs.map(x=>esc(x.name??x)).join(', ');
function prepare(){
  index=graph(data);
  ({items,goals}=index);
  index.network=mapConnections(index);
  agents=[...new Set([data.agent,...items.map(i=>i.agent)].filter(Boolean))].sort();
  resolveSelection();
}
// Navigation changes the selection without rebuilding the snapshot graph.
function resolveSelection(){
  selected=goals.find(g=>g.id===state.goal)||goals.find(g=>g.id===data.root)||goals[0];
  if(!index.byId.has(state.inspect))state.inspect='';

}

const reduceMotion=matchMedia('(prefers-reduced-motion: reduce)');
function reveal(el,x=0,y=0){
  if(!el||reduceMotion.matches)return;
  el.animate([{opacity:.48,translate:x+'px '+y+'px'},{opacity:1,translate:'0 0'}],
    {duration:215,easing:'cubic-bezier(.18,.75,.23,1)'});
}
function updateSection(el,html){
  if(el._last===html)return;
  const scroll=el.scrollTop;
  const code=el.querySelector('.lines');
  const offset=code?.scrollLeft;
  el.innerHTML=html;el._last=html;
  el.scrollTop=scroll;
  if(offset&&el.querySelector('.lines'))el.querySelector('.lines').scrollLeft=offset;
}
function switchRoot(root){
  close();
  const changed=state.root!==root;
  state.root=root;state.paused=false;
  if(changed)receive({...info,type:'state',root,live:null,data:null,connecting:true,unavailable:false});
  host.postMessage({type:'observe',root});
}
function historyEntry(){
  return {id:chosen(),mode:state.mode,links:state.links,goal:state.goal,top:$('#document').scrollTop,left:$('.lines')?.scrollLeft||0};
}
function navigate(id,mode='document',remember=true,goal,position){
  if(drawer)close(false);
  const links=mode==='map'&&(position?.links??state.links);
  const overview=mode==='objective'||mode==='activity';
  if(state.mode===mode&&id===chosen()&&remember&&goal===undefined&&
    (overview||mode==='document'&&$('.leaf.selected')&&!$('.leaf.selected').closest('.collapsed')))return;
  if(remember&&(id!==chosen()||state.mode!==mode||state.links!==links)){
    past.push(historyEntry());
    if(past.length>120)past.shift();
    future.length=0;
  }
  if(goal!==undefined)state.goal=goal;
  else if(goals.some(g=>g.id===id))state.goal=id;
  state.inspect=id;
  state.links=links;
  state.mode=mode;
  resolveSelection();
  const item=index.byId.get(id);
  if(item&&!overview){
    closedGroups.delete(groupId(item,state.groupBy));
    if(!matching(item))clearFilters();
  }
  render();
  $('#document').scrollTop=position?.top||0;
  if($('.lines'))$('.lines').scrollLeft=position?.left||0;
  if(state.left)$('.tree .selected')?.scrollIntoView({block:'nearest'});
}
function travel(from,to){
  const step=from.pop();
  if(!step)return;
  to.push(historyEntry());
  navigate(step.id,step.mode,false,step.goal,step);
}
function status(){
  if(state.source==='Live'&&data.watching)return 'Watching workspace';
  return {Offline:'Offline',Saved:'Saved workspace',Waiting:'Waiting for session',Live:'Live session'}[state.source];
}
function paintControls(){
  controls.render(state,{
    headline:data.objective||data.target||'Select a workspace',
    canBack:past.length>0,canForward:future.length>0,
    filter:[state.area,state.type,state.agent&&agentName(state.agent)].filter(Boolean).join(' / '),
    goal:selected,multiple:goals.length>1,zoom:view.zoom
  });
}
function render(){
  hideHint();
  state.source=!online?'Offline':data.saved?'Saved':data.root?'Live':'Waiting';
  const focus=document.activeElement;
  // Drawer actions can have the same ID as buttons behind the drawer. Keep
  // keyboard focus in the pane that owned it before replacing any content.
  const focusPane=focus.closest('#sheet,#explorer,#document,#inspector,header');
  const app=$('#app');
  app.classList.toggle('hide-left',!state.left);
  app.classList.toggle('hide-right',!state.right);
  app.classList.toggle('nowrap',!state.wrap);
  sizePanels();
  syncPanels();
  if(!painted)requestAnimationFrame(()=>app.classList.add('ready'));
  $('#notice').textContent=info.connecting?'Connecting…':!online?'Source unavailable. Reconnecting… Choose another workspace to switch.':data.fault||
    (data.truncated?'Some earlier records are unavailable.':'');
  if(state.mode==='map'&&!matching(index.byId.get(chosen())||{})){
    state.inspect=items.find(matching)?.id||'';
  }
  explorer();
  if(state.mode==='document'&&!state.inspect)state.inspect=chosen()||'';
  const doc=$('#document');
  if(doc.className!==state.mode)view.disconnect();
  doc.className=state.mode;
  if(state.mode==='map'){
    renderMap(doc);
  }else{
    const content=state.mode==='activity'?activity():state.mode==='objective'?objective():documentPage(index.byId.get(chosen()));
    updateSection(doc,content);
  }
  inspector();
  if(drawer?.type==='search')matches($('#find').value);
  else if(drawer)showDrawer();
  paintControls();
  if(!focus.isConnected&&focusPane?.isConnected&&focus.dataset.act){
    const replacement=[...focusPane.querySelectorAll('[data-act]')].find(b=>
      b.dataset.act===focus.dataset.act&&b.dataset.id===focus.dataset.id);
    replacement?.focus({preventScroll:true});
  }
}
function clearFilters(){state.area=state.type=state.agent=''}
function matching(i){
  return (!state.area||workArea(i)===state.area)&&(!state.type||kind(i)===state.type)&&(!state.agent||state.agent===i.agent);
}
let moveSelection,moveNavigation;
function explorer(){
  const groups=organize(items.filter(matching),state.groupBy);
  const action=(act,label,ico)=>button(act,icon(ico,17)+'<span>'+esc(label)+'</span>',label,'navitem');
  const filter=state.type||state.agent||state.area;
  const folder=groups.map(({id,name,rows})=>{
    const byAgent=id.startsWith('agent:');
    const label=byAgent?agentName(name):name;
    const symbol=byAgent?avatar(name):icon(id==='objective'?'target':'folder',16);
    const group=button('group',icon('down',14)+symbol+'<span>'+esc(label)+'</span><small>'+rows.length+'</small>',label,'folder',id);
    const files=rows.map(i=>{
      const title=itemName(i),status=stage(i);
      const author=!byAgent&&i.agent&&agents.length>1;
      const detail=[recordId(i),author&&agentName(i.agent),kind(i),byAgent&&workArea(i)].filter(Boolean).join(' · ');
      const signal=status==='saved'?tagName(i):statusName(status);
      const caption='<span class="entry"><strong>'+esc(title)+'</strong><small>'+esc(detail)+'</small>'+
        (signal?'<small class="signal '+mood(status)+'">'+esc(signal)+'</small>':'')+'</span>';
      const hint=[title,detail,statusName(status),tagName(i)].filter(Boolean).join(' · ');
      return button('inspect',(author?avatar(i.agent):fileIcon(i))+caption,hint,'leaf',i.id);
    }).join('');
    return '<section class="tree-group">'+group+'<div class="branch"><div>'+files+'</div></div></section>';
  }).join('');
  const panel=$('#explorer');
  updateSection(panel,`<div class="brand"><img src="mark.svg" width="20" height="25" alt="">Propolis${slot('brand')}</div>
    <nav><div class="selection" data-slot="sidebar" id="nav-selection" aria-hidden="true"></div>
      ${slot('search')}
      ${action('objective','Objective','target')}${action('activity','Activity','history')}
    </nav>
    <div class="tree-heading"><span>Workspace</span>${slot('tree')}</div>
    ${slot('grouping')}
    <div id="filter" data-slot="filter"></div>
    <div class="tree"><div class="tree-body"><div id="selection" class="selection" data-slot="sidebar" aria-hidden="true"></div><div id="folders"></div></div></div>
    <div class="sidebar-foot"></div>`);
  const active=$('nav [data-act="'+state.mode+'"]');
  for(const row of document.querySelectorAll('nav .navitem')){
    row.classList.toggle('selected',row===active);
    if(row===active)row.setAttribute('aria-current','page');
    else row.removeAttribute('aria-current');
  }
  moveNavigation??=followSelection($('#nav-selection'));
  moveNavigation(active);
  updateSection($('.sidebar-foot'),action('sessions',status(),'layers')+action('settings','Settings','settings'));
  updateSection($('#folders'),folder||(filter?'<p>No matching documents.</p>'+button('clear','Clear filters','Clear filters','small'):
    '<p>'+(!data.root?'Choose a workspace to see its files.':data.saved?'No files were recorded.':'New notes and proofs will appear here.')+'</p>'));
  const id=['document','map'].includes(state.mode)?chosen():null;
  const previous=$('.leaf.selected');
  if(previous&&previous.dataset.id!==id){
    previous.classList.remove('selected');
    previous.removeAttribute('aria-current');
  }
  const current=id?$('.leaf[data-id="'+CSS.escape(id)+'"]'):null;
  if(current){
    current.classList.add('selected');
    current.setAttribute('aria-current','true');
  }
  moveSelection??=followSelection($('#selection'));
  syncFolders();
}
function syncFolders(){
  for(const group of document.querySelectorAll('.tree-group')){
    const button=group.firstElementChild;
    const closed=closedGroups.has(button.dataset.id);
    group.classList.toggle('collapsed',closed);
    group.lastElementChild.inert=closed;
    button.setAttribute('aria-expanded',String(!closed));
  }
  moveSelection($('.leaf.selected'));
}

function chosen(){
  return state.inspect||selected?.id||items[0]?.id;
}
function mapCard(id,relation){
  const i=index.byId.get(id),status=stage(i),name=itemName(i);
  const who=i.agent?agentName(i.agent):'';
  const count=index.network.near.get(id).size;
  const role=[kind(i),recordId(i)].filter(Boolean).join(' · ');
  const label=[name,role,workArea(i),who,statusName(status),tagName(i),relation].filter(Boolean).join(' · ');
  const counter=count?'<span class="degree">'+icon('map',13)+count+'</span>':'';
  const signal=status==='saved'&&i.tag?tagName(i):statusName(status);
  const html='<span class="node-kind">'+(id===data.root?icon('target',16):fileIcon(i))+
    '<span>'+esc(role)+'</span>'+counter+'</span><strong>'+esc(name)+'</strong>'+
    '<span class="node-meta">'+(who?avatar(i.agent)+'<span>'+esc(who)+'</span>':'')+
    '<small class="'+mood(status)+'">'+esc(signal)+'</small></span>'+
    (relation?'<span class="node-relation">'+esc(relation)+'</span>':'');
  return {html,label};
}
function renderMap(doc){
  const visible=items.filter(matching);
  if(!visible.length){
    view.disconnect();
    updateSection(doc,'<article class="empty">'+icon('map',28)+'<h1>'+
      (items.length?'No matching documents':'No documents to map')+'</h1>'+
      (items.length?button('clear','Clear filters','Clear filters','small'):'Proofs and their inputs will appear here as agents write.')+'</article>');
    return;
  }
  const id=chosen(),count=index.network.near.get(id)?.size||0;
  updateSection(doc,`<div class="map-bar">${slot('map-mode')}${slot('map')}</div>
    <div id="plane" tabindex="0" aria-label="Research map. Arrow keys pan, plus and minus zoom, zero fits the map. Select a card to trace its links."><div id="layer"></div></div>
    <div class="map-caption"></div>${slot('zoom')}`);
  $('.map-caption').textContent=state.links?
    (count?count+' linked document'+(count===1?'':'s')+' · All references':'No direct links for this document'):
    visible.length+' of '+items.length+' documents · '+(state.groupBy==='agent'?'By agent':'By work area');
  view.show($('#plane'),{items:visible,by:state.groupBy,root:data.root,id,focus:state.links,card:mapCard,
    filter:JSON.stringify([state.agent,state.area,state.type]),...index.network});
}

function inspector(){
  const panel=$('#inspector');
  updateSection(panel,`<div class="inspector-heading">${icon('workspace',19)}<h2>Details</h2>${slot('info')}</div>
    <div class="inspector-scroll"><div id="summary"></div><div id="dependencies"></div>
    <div id="checks"></div><div id="people"></div></div>`);
  const current=index.byId.get(chosen());
  const {attention,running,checked,counts}=activitySummary(items);
  const heading=(name,n)=>'<h3>'+esc(name)+(n==null?'':'<small>'+n+'</small>')+'</h3>';
  const section=body=>body?'<section>'+body+'</section>':'';
  const queue=(name,rows)=>rows.length?section(heading(name,rows.length)+rows.map(item=>
    button('inspect',fileIcon(item)+'<span>'+esc(itemName(item))+'</span><small>'+esc(statusName(stage(item)))+'</small>',
      itemName(item),'reference'+(item.id===current?.id?' selected':''),item.id)).join('')):'';
  const overview=data.root?`<div class="overview">
    <span><strong>${items.length}</strong>Files</span><span><strong>${checked}</strong>Checked</span>
    <span><strong>${running.length}</strong>Running</span></div>`:'';
  updateSection($('#summary'),section((selected?slot('goal'):'')+overview));
  updateSection($('#checks'),queue('Needs attention',attention)+queue('In progress',running));
  const detail=current&&state.mode==='map'?
    '<div class="map-detail"><h3>'+esc(itemName(current))+'</h3><p>'+
    esc([kind(current),workArea(current),current.agent&&agentName(current.agent),statusName(stage(current)),tagName(current)].filter(Boolean).join(' · '))+
    '</p></div>':'';
  updateSection($('#dependencies'),current?section(detail+connections(current)):'');
  updateSection($('#people'),agents.length?section(heading('Contributors',agents.length)+agents.map(agent=>
    button('agent',avatar(agent)+'<span>'+esc(agentName(agent))+'</span><small>'+(counts.get(agent)??0)+'</small>',
      'Filter by '+agentName(agent),'contributor'+(state.agent===agent?' selected':''),agent)).join('')):
    '<div class="empty">'+icon('agents',24)+'<strong>Agent activity</strong>Checks and dependencies will appear as agents work.</div>');
}
function connections(i){
  const inputs=index.inputs.get(i.id)||[],goal=i.conclusion;
  const uses=(index.uses.get(i.id)||[]).filter(id=>id!==goal?.id);
  function ref(id,revision,stale,rel,changed){
    const item=index.byId.get(id);
    const relation=rel?.replaceAll('_',' ');
    const label=stale?'Stale':rel==='attempted_by'?'attempt':relation|| (revision?'r'+revision:agentName(item?.agent));
    if(!item)return '<p class="flag">'+esc(id)+' · Missing input</p>';
    const detail=stale&&revision===item.revision?'An input of this revision changed':
      stale?'Needs revision '+revision+' · Current revision '+item.revision:
      changed?'Recorded at revision '+revision+' · Current revision '+item.revision:
      rel&&revision?relation+' · r'+revision:label;
    return button('inspect',fileIcon(item)+'<span>'+esc(itemName(item))+'</span><small>'+esc(label)+'</small>'+icon('right',14),
      itemName(item)+' · '+detail,'reference'+(stale?' outdated':''),id);
  }
  return (goal?'<h3>Conclusion</h3>'+ref(goal.id,goal.revision,goal.stale,goal.rel,goal.changed):'')+
    (inputs.length?'<h3>Inputs</h3>'+inputs.map(x=>ref(x.id,x.revision,x.stale,x.rel,x.changed)).join(''):'')+
    (uses.length?'<h3>Used by</h3>'+uses.map(id=>ref(id,null,false,
      index.inputs.get(id).filter(x=>x.id===i.id&&!x.stale).map(x=>x.rel).filter(Boolean).join(' · '))).join(''):'');
}

let lastSource;
function renderSource(text,kind){
  if(lastSource?.text===text&&lastSource.kind===kind)return lastSource.html;
  const highlight=highlighter(kind);
  const html=text.length>180000?'<pre data-lg-ignore>'+esc(text)+'</pre>':'<div class="lines" data-lg-ignore>'+text.split(/\r?\n/).map((line,n)=>
    '<div class="line"><span class="num" aria-hidden="true">'+(n+1)+'</span><code>'+highlight(line)+'</code></div>').join('')+'</div>';
  lastSource={text,kind,html};
  return html;
}
function sourceBlock(i){
  if(!i)return '';
  const diagnostic=diagnostics(i);
  const notebook=i.kind==='draft';
  const label=notebook?'Lean notebook':i.kind==='lean'?'Lean 4':kind(i);
  const origin=i.draftId?' title="'+esc(itemName(index.byId.get(i.draftId))+' · '+agentName(i.draftAgent))+'"':'';
  const previous=notebook?index.byId.get(i.draftId)?.previouslyChecked:i.previouslyChecked;
  const text=String(i.content??'');
  return `${i.stale?'<p class="flag">An input changed. This item is stale.</p>':''}
    ${i.prose&&i.prose!==i.research&&i.prose!==i.title?prose(i.prose,index.byId):''}
    ${i.scope?'<h3>Scope</h3><p class="prose">'+esc(i.scope)+'</p>':''}
    ${i.imports?.length?'<h3>Modules</h3><p>'+list(i.imports)+'</p>':''}
    ${text&&!i.synthetic?`<section class="editor">${i.kind==='text'?prose(text,index.byId):
      `<div class="editorbar">${fileIcon(i)}<span${origin}>${esc(label)}</span>${slot('code',i.id)}</div>${renderSource(text,i.kind)}`}</section>`:''}
    ${previous&&!i.stale?'<p class="flag">This '+(notebook?'draft':'revision')+' passed an earlier check. Recheck it in this session to confirm.</p>':''}
    ${i.result?.output?`<h3>${i.archived?'Archived output':'Output'}</h3><pre>${esc(i.result.output)}</pre>`:''}
    ${i.check?.info?.length?'<h3>Lean output</h3><pre>'+esc(i.check.info.map(m=>m.text).join('\n'))+'</pre>':''}
    ${i.check?.goals?.length?'<h3>Open goals</h3><pre>'+esc(i.check.goals.join('\n\n'))+'</pre>':''}
    ${diagnostic?'<h3>Diagnostic</h3><pre>'+esc(diagnostic)+'</pre>':''}
    ${i.check?.exports?.length?'<h3>Exports</h3><p>'+list(i.check.exports)+'</p>':''}
    ${evidence(i)}`;
}
function evidence(i){
  const verification=i.type==='proof'&&i.check?.verification,env=i.result?.environment;
  if(!verification&&!env)return '';
  const rows=verification?[
    ['Theorem',verification.theorem],['Toolchain',verification.toolchain],
    ['Mode',verification.freshReplay?'Fresh replay':verification.mode],
    ['Axioms',verification.axioms?.join(', ')||'None'],['Target',verification.targetHash],
    ['Source',verification.sourceHash],['Environment',verification.environment]
  ]:[
    ['Runtime',env.version||env.language],['Platform',[env.os,env.arch].filter(Boolean).join(' ')],
    ['Exit code',i.result.exitCode],['Time limit',env.timeoutMs&&env.timeoutMs+' ms'],
    ['Inputs',env.inputsHash],['Source',env.sourceHash]
  ];
  const text=rows.filter(([,v])=>v!=null&&v!=='').map(([k,v])=>k+'  '+v).join('\n');
  return text?'<h3>'+(verification?'Lean verification':'Experiment details')+'</h3><pre>'+esc(text)+'</pre>':'';
}
function objective(){
  const sections=organize(items.filter(i=>i.id!==data.root&&matching(i)),state.groupBy).map(({name,rows})=>{
    return '<h3>'+esc(name)+' · '+rows.length+'</h3>'+rows.map(i=>{
      const meta=[kind(i),recordId(i),i.agent&&agentName(i.agent),tagName(i)].filter(Boolean).join(' · ');
      const preview=i.type==='handoff'?'<span class="brief">'+esc(i.content?.slice(0,320))+'</span>':'';
      return button('inspect',fileIcon(i)+'<span><strong>'+esc(itemName(i))+'</strong><small>'+esc(meta)+
        '</small>'+preview+'</span>'+chip(stage(i)),itemName(i),'event',i.id);
    }).join('');
  }).join('');
  return `<article><h1>Objective</h1>
    <p class="proposition">${esc(data.objective||data.target||'No objective yet.')}</p>
    ${data.target&&data.objective&&data.target!==data.objective?'<h3>Statement</h3><p class="prose">'+esc(data.target)+'</p>':''}
    ${index.byId.has(data.root)?slot('open-goal',data.root):''}${sections}</article>`;
}
function documentPage(i){
  if(!i)return `<article class="empty">${icon('workspace',28)}<h1>${data.saved?'No saved documents':data.root?'Workspace ready':'Waiting for a session'}</h1>
    <p>${esc(data.objective||(data.saved?'This workspace has no recorded proofs, notes or experiments.':data.root?'New proofs, notes and experiments will appear here.':'Start work in this project or select another workspace.'))}</p>
    ${button('sessions','Choose workspace','Choose workspace','small')}</article>`;
  const goal=goals.find(g=>g.id===i.id);
  const focus=goal?.research||goal?.focus||i.proposition;
  return `<article><div class="titleline"><h1>${esc(itemName(i))}</h1>
    ${i.kind==='text'?slot('note',i.id):''}</div>
    <div class="meta">${chip(stage(i))}
      <span>${esc(kind(i))}</span>
      ${workArea(i)?button('area-filter',icon('folder',15)+esc(i.area),'Filter by '+i.area,'by',i.area):''}
      ${i.tag?'<span>'+esc(tagName(i))+'</span>':''}
      ${i.agent?button('agent',icon('agent',15)+esc(agentName(i.agent)),'Filter by agent','by',i.agent):''}
      ${/^[@#]/.test(i.id)?'<span>'+esc(i.id)+'</span>':''}
      ${i.revision>1?'<span>Revision '+esc(i.revision)+'</span>':''}
      ${i.check?.elapsedMs!=null?'<span>'+esc(i.check.elapsedMs)+' ms</span>':''}
      ${i.updated?'<time title="'+esc(date(i.updated))+'">'+esc(time(i.updated))+'</time>':''}</div>
    ${focus?`<section class="focus"><h3>Statement</h3><div class="math">${esc(focus)}</div></section>`:''}
    ${i.draftTarget?`<section class="focus"><h3>Draft target</h3><div class="math">${esc(i.draftTarget)}</div></section>`:''}
    ${sourceBlock(i)}${state.right?'':connections(i)}</article>`;
}
function activity(){
  const log=activityEvents(data,index);
  if(state.reverse)log.reverse();
  let day='';
  const rows=log.filter(e=>(!state.agent||e.who===state.agent)&&(!state.area||e.item&&workArea(e.item)===state.area)&&
    (!state.type||e.item&&kind(e.item)===state.type)).map(e=>{
    const d=date(e.at),heading=day!==d?'<h3>'+esc(d)+'</h3>':'';
    day=d;
    const label=statusName(e.status),title=e.title||(e.item?itemName(e.item):label);
    const detail='<time>'+esc(time(e.at))+'</time><span><strong>'+esc(title)+'</strong><small>'+esc(label)+'</small></span><span>'+esc(agentName(e.who))+'</span>';
    return heading+(e.item?button('inspect',detail,title,'event',e.item.id):'<div class="event">'+detail+'</div>');
  }).join('');
  return '<article><div class="titleline"><h1>Activity</h1>'+slot('sort')+'</div>'+
    (rows||'<p class="quiet">No activity to display.</p>')+'</article>';
}

function matches(query){
  const search=searchFor(query),rows=[];
  for(const i of items){
    const name=itemName(i);
    const meta=[kind(i),i.agent&&agentName(i.agent),i.area,statusName(i.stale?'stale':i.status),i.id].filter(Boolean).join(' · ');
    const hit=search(name,meta,i.title,i.content,i.prose,i.research,i.scope,i.tag,i.name,i.proposition,i.imports?.join(' '),i.result?.output,diagnostics(i),
      i.check?.goals?.join(' '),i.check?.exports?.map(x=>x.name??x).join(' '));
    if(!hit)continue;
    const snippet=hit.excerpt?`<small class="excerpt">${hit.excerpt}</small>`:'';
    rows.push(button('inspect',`<span class="link-label"><strong>${hit.title}</strong><small>${hit.description}</small>${snippet}</span>`,name,'link',i.id));
  }
  const results=$('#matches');
  $('#count').textContent=rows.length.toLocaleString()+(rows.length===1?' result':' results');
  updateSection(results,rows.join('')||(items.length?'<p>No matches. Try another term or a document ID.</p>':'<p>No documents in this workspace yet.</p>'));
  if(query!==results._query)results.scrollTop=0;
  results._query=query;
}

function link(act,id,name,desc='',active=false){
  return button(act,`<span class="link-label"><strong>${esc(name)}</strong>${desc?`<small>${esc(desc)}</small>`:''}</span>${icon(active?'check':'right',17)}`,name,'link'+(active?' current':''),id);
}
const sheet=$('#sheet');
function positionSheet(){
  if(!drawer||!sheet.classList.contains('floating'))return;
  const anchor=$(drawer.anchor);
  if(!anchor)return close(false);
  const r=anchor.getBoundingClientRect(),gap=10;
  const x=drawer.type==='filters'?r.right-sheet.offsetWidth:r.left;
  sheet.style.setProperty('--space',Math.max(150,innerHeight-r.bottom-18)+'px');
  const left=Math.max(gap,Math.min(innerWidth-sheet.offsetWidth-gap,x));
  sheet.style.left=left+'px';
  sheet.style.transformOrigin=(r.left+r.width/2-left)+'px 0';
  sheet.style.top=r.bottom+7+'px';
}
new ResizeObserver(positionSheet).observe(sheet);
window.addEventListener('resize',positionSheet);
function syncPanels(){
  $('#explorer').inert=!state.left||(!sheet.hidden&&sheet.classList.contains('side-left'));
  $('#inspector').inert=!state.right||(!sheet.hidden&&sheet.classList.contains('side-right'));
}
let paneAnimation;
function arrange(){
  paneAnimation?.cancel();
  sheet.removeAttribute('data-exiting');
  sheet.inert=false;
  const {type,anchor}=drawer;
  const floating=anchor==='.project'||type==='filters';
  const right=['goals','info'].includes(type);
  sheet.className=floating?'floating':right?'side-right':'side-left';
  sheet.dataset.view=type;
  sheet.style.left=sheet.style.top='';
  sheet.hidden=false;
  syncPanels();
  showDrawer();
  paintControls();
  positionSheet();
  $('.pane-content').scrollTop=0;
  paneAnimation=transitionPane(sheet,drawer.trigger,true);
  if(type==='search'){
    matches($('#find').value);$('#find').focus();
  }else $('#detail [data-act=close]')?.focus({preventScroll:true});
}
function show(type,id='',trigger){
  if(type==='sessions')host.postMessage({type:'sessions'});
  const nested=drawer&&trigger&&sheet.contains(trigger);
  if(nested)paneHistory.push(drawer);
  else paneHistory=[];
  const anchor=trigger?.matches('.project')?'.project':type==='filters'?'[data-act=filters]':'';
  drawer={type,id,anchor,trigger};
  arrange();
}
function close(restore=true){
  if(!drawer)return;
  const trigger=paneHistory[0]?.trigger||drawer.trigger;
  drawer=null;paneHistory=[];
  function clearPane(){
    sheet.removeAttribute('data-exiting');
    paneAnimation=null;
    updateSection($('#detail'),'');
    paintControls();
  }
  // Closing during an entrance starts at the current pose. Release input
  // immediately, and cancel the old animation if another pane takes over.
  const exit=transitionPane(sheet,trigger,false);
  paneAnimation?.cancel();
  sheet.inert=true;
  if(exit)sheet.setAttribute('data-exiting','');
  sheet.hidden=true;
  syncPanels();
  if(exit){
    paneAnimation=exit;
    exit.onfinish=()=>{if(paneAnimation===exit)clearPane()};
  }else clearPane();
  if(restore&&trigger?.isConnected)trigger.focus({preventScroll:true});
}
function showDrawer(){
  const {type}=drawer;
  let title='',body='';
  switch(type){
    case 'search':
      title='Search';
      body=slot('find')+'<div id="count" role="status"></div><div id="matches" data-lg-ignore></div>';
      break;
    case 'sessions':{
      title='Workspaces';
      const sessions=info.sessions??[];
      const following=state.root==='waiting'||!state.root&&!!info.live;
      const rows=sessions.map(s=>{
        const active=state.root===s.selector||following&&(info.live?.selector?s.selector===info.live.selector:s.local)||
          state.root.startsWith('live:')&&s.selector.startsWith(state.root+':')&&s.agent===data.agent;
        const details=[s.project,[s.source,s.pid].filter(Boolean).join(' '),s.agent,s.memory?'In memory':'',s.pending?'Checking':'']
          .filter(Boolean).join(' · ');
        return link('root',s.selector,s.title||s.project,details,active);
      });
      const watching=info.watching??[];
      if(!sessions.some(s=>s.local)&&!watching.length){
        rows.unshift(link('root','waiting',info.live?.objective||info.live?.target||
          (info.embedded?'Follow this agent':'Follow local session'),info.project,following));
      }
      body=(rows.length?'<h3>Live sessions</h3>'+rows.join(''):'')+
        (watching.length?'<h3>Research workspaces</h3>'+watching.map(r=>
          link('root',r.selector,r.title||r.project,[r.project,r.agent,time(r.updated)].filter(Boolean).join(' · '),
            state.root===r.selector||following&&info.live?.selector===r.selector)
        ).join(''):'')+
        (info.saved?.length?'<h3>Saved · '+esc(info.project)+'</h3>'+info.saved.map(r=>
          link('root',r.root,r.objective||r.target||r.root,date(r.updated),data.saved&&r.root===data.root)).join(''):'');
      break;
    }
    case 'goals':
      title='Notebooks';
      body=goals.map(x=>link('choose',x.id,x.title||x.focus||x.id,statusName(x.status),x.id===selected?.id)).join('');
      break;
    case 'filters':
      title='Filter workspace';
      const areas=[...new Set(items.map(workArea).filter(Boolean))].sort();
      const areaOptions=areas.length?'<h3>Work area</h3><div class="options">'+['',...areas].map(a=>
        button('area-filter',esc(a||'All'),a||'All','small'+(state.area===a?' applied':''),a)).join('')+'</div>':'';
      body=areaOptions+`<h3>Item type</h3><div class="options">${['',...new Set(items.map(kind))].map(t=>button('type',esc(t||'All'),t||'All','small'+(state.type===t?' applied':''),t)).join('')}</div>
         <h3>Agent</h3><div class="options">${['',...agents].map(a=>button('agent-filter',esc(a?agentName(a):'All'),a||'All','small'+(state.agent===a?' applied':''),a)).join('')}</div>

         ${button('clear','Reset filters','Reset filters','plain under')} ${button('close','Done','Done','small applied done')}`;
      break;
    case 'settings':
      title='View settings';
      body='<div id="preferences" data-slot="preferences"></div>'+link('info','','Reading workspace details')+link('sessions','','Switch workspace')+
        '<p class="quiet">The live updates switch pauses this view. Proof work continues in Propolis.</p>';
      break;
    case 'info':
      title='Workspace details';
      body='<p>Checked counts verified Lean documents and the statements they prove or refute. Finished experiments supply evidence. A conditional proof still has outstanding obligations.</p><p>Open a flagged item to read diagnostics. Select a stale input to inspect its latest revision.</p><p>Group the sidebar by work area or agent. A named area brings the handoff, approach and supporting records together.</p><p>Workspace maps the filtered records. Arrows point from each record to its references. Coral dashes mark stale pins. Select a card and choose Connections to see every direct link, including records outside the filter. Select a neighbor to continue tracing. Use Read document to open the selection.</p><p>Drag or scroll to pan. Hold Ctrl while scrolling to zoom. Press 0 to fit the map.</p>';
      break;
  }
  const node=$('#detail');
  const scroll=node.querySelector('.pane-content')?.scrollTop||0;
  const html=`<div class="bar">${paneHistory.length?slot('back'):''}<h2 id="pane-title">${esc(title)}</h2>${slot('close')}</div><div class="pane-content">${body}</div>`;
  updateSection(node,html);
  node.querySelector('.pane-content').scrollTop=scroll;
}


document.addEventListener('pointerdown',e=>{
  if(drawer&&sheet.classList.contains('floating')&&!sheet.contains(e.target)&&!e.target.closest(drawer.anchor))close(false);
});
document.addEventListener('click',async e=>{
  const b=e.target.closest('[data-act]');
  if(!b||!info||b.disabled)return;
  const {act,id=''}=b.dataset;
  if(drawer&&!sheet.contains(b)){
    const same=drawer.type===act&&drawer.id===id;
    close(false);
    if(same)return;
  }
  switch(act){
    case 'close':return close();
    case 'back':drawer=paneHistory.pop();return arrange();
    case 'prev':return travel(past,future);
    case 'next':return travel(future,past);
    case 'root':return switchRoot(id);
    case 'choose':return navigate(id,'document',true,id);
    case 'inspect':return navigate(id,state.mode==='map'&&!drawer?'map':'document');
    case 'map-select':return navigate(id,'map');
    case 'read':return navigate(chosen());
    case 'objective':
    case 'activity':return navigate(chosen(),act);
    case 'in':return view.scale(1.2);
    case 'out':return view.scale(1/1.2);
    case 'fit':return view.fit();
    case 'group':
      if(closedGroups.has(id))closedGroups.delete(id);else closedGroups.add(id);
      return syncFolders();
    case 'fold':
      if(closedGroups.size)closedGroups.clear();else items.forEach(i=>closedGroups.add(groupId(i,state.groupBy)));
      return syncFolders();
    case 'agent':
      state.left=true;
      state.type=state.area='';state.agent=state.agent===id?'':id;
      return render();
    case 'left':
    case 'right':
    case 'wrap':
    case 'reverse':{
      const key=act;
      state[key]=!state[key];
      set(key,state[key]?'1':'0');
      return render();
    }
    case 'clear':close();clearFilters();return render();
    case 'area-filter':
      if(!drawer){
        clearFilters();
        state.left=true;
      }
      state.area=id;
      return render();
    case 'type':state.type=id;return render();
    case 'agent-filter':state.agent=id;return render();
    case 'copy':{
      const highlight=name=>b.querySelector('.icon path')?.setAttribute('d',paths[name]);
      try{
        await navigator.clipboard.writeText(index.byId.get(id)?.content||'');
        highlight('check');
        feedback('Copied to clipboard');
      }catch{
        feedback('Select the source and press Ctrl+C');
        highlight('info');
      }
      setTimeout(()=>highlight('copy'),1500);
      return;
    }
    default:show(act,id,b);
  }
});

document.addEventListener('keydown',e=>{
  if(!info)return;
  const key=e.key.toLowerCase();
  if(drawer&&key==='escape'){
    e.preventDefault();
    if(paneHistory.length){drawer=paneHistory.pop();return arrange()}
    return close();
  }
  if(e.ctrlKey&&key==='o'){
    e.preventDefault();return show('sessions','',$('.project'));
  }
  if(drawer?.type==='sessions'&&['arrowup','arrowdown'].includes(key)){
    const rows=[...sheet.querySelectorAll('[data-act=root]')];
    const i=rows.indexOf(e.target);
    e.preventDefault();
    if(!rows.length)return;
    const down=key==='arrowdown';
    const start=down?0:rows.length-1;
    rows[i<0?start:(i+(down?1:-1)+rows.length)%rows.length].focus();
    return;
  }
  if(e.target.id==='find'){
    if(key==='enter')$('#matches button')?.click();
    if(key==='arrowdown'){e.preventDefault();$('#matches button')?.focus()}
    return;
  }
  if(drawer?.type==='search'&&e.target.closest('#matches')&&['arrowup','arrowdown'].includes(key)){
    e.preventDefault();
    if(key==='arrowup')(e.target.previousElementSibling||$('#find')).focus();
    else e.target.nextElementSibling?.focus();
    return;
  }
  if(e.altKey&&key==='arrowleft')return travel(past,future);
  if(e.altKey&&key==='arrowright')return travel(future,past);
  if(key==='/'||e.ctrlKey&&key==='k'){e.preventDefault();return show('search','',$('[data-act=search]'))}
  if(e.ctrlKey&&(key==='b'||key==='j')){
    e.preventDefault();
    $('[data-act="'+(key==='b'?'left':'right')+'"]').click();
  }
});
let feedbackTimer;
function feedback(message){
  const node=$('#feedback');
  clearTimeout(feedbackTimer);
  controls.notify(message);
  if(!message)return;
  reveal(node,0,4);
  feedbackTimer=setTimeout(()=>controls.notify(''),2600);
}
function changesSince(previous){
  const changed=changedDocuments(previous,items);
  if(!changed.length)return;
  const first=changed[0],added=!previous.byId.has(first.id);
  const who=first.agent?agentName(first.agent):'Propolis';
  feedback(changed.length===1?who+(added?' added ':' updated ')+itemName(first):changed.length+' documents updated');
  if(reduceMotion.matches)return;
  const ids=new Set(changed.map(i=>i.id));
  for(const row of document.querySelectorAll('.leaf,.node')){
    if(ids.has(row.dataset.id))row.animate([{backgroundColor:'#ffb33e42'},{backgroundColor:getComputedStyle(row).backgroundColor}],{duration:1350,easing:'ease-out'});
  }
}
let painted=false;
function receive(snapshot){
  if(snapshot.type==='sessions'){
    if(info){
      info.sessions=snapshot.sessions;
      info.watching=snapshot.watching;
      if(snapshot.saved)info.saved=snapshot.saved;
      if(drawer?.type==='sessions')render();
    }
    return;
  }
  if(snapshot.type==='offline'){
    if(state.paused||snapshot.root!=null&&snapshot.root!==state.root)return;
    snapshot={...info,type:'state',root:state.root,live:null,data:null,connecting:false,unavailable:true};
  }
  if(snapshot.type!=='state'||snapshot.root!==state.root||state.paused)return;
  const switched=info?.root!==snapshot.root;
  info=snapshot;
  const last=data?.root,previous=index,wasLive=state.source==='Live';
  data=info.data||{root:null,items:[],notebooks:[],events:[]};
  if(switched||last!==data.root){
    feedback('');
    lastSource=null;
    $('#document').scrollTop=0;
    if(drawer?.type!=='sessions')close();
    past.length=0;future.length=0;closedGroups.clear();
    clearFilters();
    Object.assign(state,{inspect:'',links:false,goal:'',mode:'document'});
    view.disconnect();
  }
  prepare();
  online=!info.unavailable;
  render();
  document.title=data.root&&info.observedProject?
    'Propolis Workspace — '+info.observedProject:'Propolis Workspace';
  if(!switched&&wasLive&&last===data.root&&state.source==='Live')changesSince(previous);
  if(!painted){
    painted=true;
    // The host's optional capture mode waits for the first rendered scene.
    Promise.race([controls.ready,new Promise(resolve=>setTimeout(resolve,5500))])
      .then(()=>host.postMessage({type:'painted'}));
  }
}
if(host){
  host.addEventListener('message',e=>receive(e.data));
  host.postMessage({type:'observe',root:''});
}else $('#notice').textContent='Open this workspace in Propolis Desktop.';
