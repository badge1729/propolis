import {graph,diagnostics,activitySummary,activityEvents,changedDocuments,
  stage,mood,statusGroup} from './graph.js';
import {reader} from './reader.js';
import {homeSessions,mergeDocument,workspaceSections,workspaceTransition} from './sessions.js';
import {organize,treeFor,page,pageSize,revealItem,dependentLabel,workArea,withinArea,sidebarTitle} from './organization.js';
import {connections as mapConnections} from './map.js';
import {initialMap,proofRoute} from './proof.js';
import {mapViewport} from './viewport.js';
import {browserHost} from './browser.js';
import {mountControls,followSelection} from './controls.js';

import {setupSidebar,setupHints,transitionFolders} from './panels.js';
import {esc,searchFor,highlighter,prose,headingText,button,referenceButton} from './content.js';

const $=selector=>document.querySelector(selector);
const paths={
  download:'M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5',
  sidebar:'M3 4h18v16H3zM10 4v16',
  agent:'M16 8a4 4 0 11-8 0 4 4 0 118 0M4 20a8 6.5 0 0116 0',
  agents:'M13 8a3.5 3.5 0 11-7 0 3.5 3.5 0 117 0M2 19a7 5.5 0 0115 0M16 5a3 3 0 010 6M18 14q4 1 4 5',
  wrap:'M4 6h16M4 12h13a3 3 0 010 6h-5m3-3-3 3 3 3M4 18h4',
  layers:'M3 8l9-5 9 5-9 5zM3 12l9 5 9-5M3 16l9 5 9-5',
  fold:'M5 9l7-6 7 6M5 15l7 6 7-6',
  history:'M3 10a9 9 0 11.7 6M3 4v6h6m3-3v5l3 2',
  workspace:'M8 3h8v5H8zM3 16h7v5H3zM14 16h7v5h-7zM12 8v4M6.5 16v-4h11v4',
  target:'M21 12a9 9 0 11-18 0 9 9 0 1118 0M16 12a4 4 0 11-8 0 4 4 0 118 0',
  fit:'M3 9V4h5M16 4h5v5M21 15v5h-5M3 15v5h5',
  plus:'M5 12h14M12 5v14',minus:'M5 12h14',
  left:'M14 5l-7 7 7 7',
  map:'M10 6a3 3 0 11-6 0 3 3 0 116 0M20 11a3 3 0 11-6 0 3 3 0 116 0M10 18a3 3 0 11-6 0 3 3 0 116 0M9.6 7.5l4.5 2.3m.5 3L9.4 16',
  down:'M6 9l6 6 6-6',right:'M9 6l6 6-6 6',
  close:'M6 6l12 12M18 6L6 18',check:'M4 12l5 5L20 6',
  settings:'M10 2.7h4l.8 2.5 2.3 1.3 2.6-.5 2 3.5-1.8 2v2l1.7 1.7-2 3.4-2.5-.5-2.4 1.4-.7 2.1h-4l-.7-2.1-2.4-1.4-2.5.5-2-3.4L4 13.4v-2L2.3 9.5l2-3.5 2.6.5 2.3-1.3ZM15.4 12a3.4 3.4 0 11-6.8 0 3.4 3.4 0 116.8 0',
  book:'M12 6C9 4 6 3.5 2.5 4.5V19C6 18 9 18.5 12 20C15 18.5 18 18 21.5 19V4.5C18 3.5 15 4 12 6V20',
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
const slot=(name,id='')=>`<span data-slot="${name}" data-id="${esc(id)}"></span>`;

const host=window.chrome?.webview??await browserHost();
const generation=crypto.randomUUID();
const get=(name,initial='')=>{
  if(host?.preferences)return host.preferences[name]??initial;
  try{return localStorage.getItem('propolis-'+name)??initial}catch{return initial}
};
function set(name,value){
  if(host?.preferences)return host.setPreference(name,value);
  try{localStorage.setItem('propolis-'+name,value)}catch{}
}
const state={root:'',goal:'',mapMode:'',proofId:'',inspect:'',agent:'',area:'',type:'',status:'',groupBy:get('grouping')==='agent'?'agent':'area',mode:'document',paused:false,
  left:get('left')!=='0',wrap:get('wrap')!=='0',
  contrast:get('contrast')!=='0',seconds:get('seconds')==='1',reverse:false};
const view=mapViewport(paintControls);
const expanded=new Map(),pages=new Map(),past=[],future=[];
let followItem=true;
function pagerMarkup(pager){
  return pager?`<span data-slot="pages" data-id="${esc(pager.key)}" data-number="${pager.number}" data-count="${pager.count}"></span>`:'';
}
function listPage(rows,key,format,size){
  const part=page(rows,key,pages,size);
  const body=part.rows.map(format).join('');
  return part.pager?'<div data-page-list="'+esc(key)+'">'+body+'</div>'+pagerMarkup(part.pager):body;
}
let data,info,catalog={},items=[],goals=[],agents=[],index,selected,drawer,paneHistory=[];
let home=false,transfer='',transferring=false;
const documents=reader(message=>host.postMessage({...message,generation}));
let opened,readingPosition;
const controls=mountControls($('#controls'),{
  paths,matches(query){if(drawer?.type==='search'){matches(query);paintControls()}},
  menuChange(trigger,open){
    if(!trigger||!info)return;
    const key=trigger.dataset.menu;
    if(open)show(key==='project'?'sessions':key,'',trigger);
    else if(drawer?.trigger===trigger)close(false);
  },
  toggle(key,value){
    state[key]=value;
    set(key,value?'1':'0');
    if(home)paintControls();
    else render();
  },
  changeView(mode){
    if(mode==='document'&&index.route)return readStep();
    const id=mode==='map'&&!matching(index.byId.get(chosen())||{})?items.find(matching)?.id:chosen();
    // When returning from a note, keep the selected document on the map.
    const outside=mode==='map'&&state.mapMode==='proof'&&!state.proofId&&
      !['statement','proof'].includes(index.byId.get(id)?.kind);
    navigate(id,mode,true,undefined,{proofId:state.proofId,mapMode:outside?'workspace':state.mapMode});
  },
  changeGrouping(groupBy){
    state.groupBy=groupBy;
    set('grouping',groupBy);
    expanded.clear();
    followItem=true;
    render();
    $('.tree .selected')?.scrollIntoView({block:'nearest'});
  },
  changeMap(mode){
    navigate(chosen(),'map',true,undefined,{mapMode:mode});
  },
  follow(live){
    state.paused=!live;
    host.postMessage(live?{type:'observe',root:state.root}:{type:'pause'});
    render();
  }
});
const sizeSidebar=setupSidebar($('#app'),state,get,set);
const hideHint=setupHints($('#hint'),controls.showHint);
const agentName=a=>a||'Unattributed';
const itemName=i=>i?.title||i?.id||'Untitled';
const recordId=i=>/^[@#]/.test(i.id)?i.id:'';
const tagName=i=>i.tag?.replaceAll('_',' ')||'';
const labels={statement:'Statement',definition:'Definition',proof:'Proof',program:'Program',document:'Document'};
const kind=i=>i.isRoot?'Objective':labels[i.kind]||'Document';
const language=i=>({python:'Python',javascript:'JavaScript',shell:'Shell',rust:'Rust'})[i.language]||'Program';
const statusName=s=>({interrupted:'Unfinished',timeout:'Timed out'})[s]||
  (s?s[0].toUpperCase()+s.slice(1):'Saved');
const time=at=>!at||isNaN(Date.parse(at))?'—':new Date(at).toLocaleTimeString('en-GB',{hour:'2-digit',minute:'2-digit',...(state.seconds?{second:'2-digit'}:{})});
const date=at=>!at||isNaN(Date.parse(at))?'':new Date(at).toLocaleDateString(undefined,{month:'short',day:'numeric',year:'numeric'});
function chip(s){
  return `<span class="chip ${mood(s)}">${esc(statusName(s))}</span>`;
}
function avatar(a,model=index){
  const h=(model.avatarIndex.get(a)??0)%6;
  return `<span title="${esc(agentName(a))}" aria-hidden="true" class="avatar a${h}">${esc(agentName(a)[0].toUpperCase())}</span>`;
}
function fileIcon(i){
  if(i.isRoot)return icon('target',16);
  if(i.kind==='proof')return '<span class="forall" aria-hidden="true">∀</span>';
  return icon(({statement:'file',definition:'book',program:'code'})[i.kind]||'text',16);
}
const list=xs=>xs.map(x=>esc(x.name??x)).join(', ');
function workspaceIndex(snapshot){
  const model=graph(snapshot);
  const names=[...new Set(model.items.map(i=>i.agent).filter(Boolean))].sort();
  model.avatarIndex=new Map(names.map((a,i)=>[a,i]));
  return model;
}
function prepare(){
  index=workspaceIndex(data);
  ({items,goals}=index);
  index.summary=activitySummary(items);
  agents=[...index.avatarIndex.keys()];
  resolveSelection();
}
// Navigation changes the selection without rebuilding the snapshot graph.
function resolveSelection(){
  const goal=index.byId.get(state.goal);
  selected=goal?.kind==='statement'?goal:index.byId.get(data.root)||goals[0];
  if(data.root&&!index.byId.has(state.inspect)){state.inspect='';state.pin=undefined}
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
function followFeatured(current){
  const last=get('last-session');
  const all=homeSessions(catalog);
  const featured=all.find(row=>row.selector===last)||all[0];
  const changed=!home.all||home.featured?.selector!==featured?.selector;
  if(changed)home={};
  Object.assign(home,{all,featured,recent:!!featured&&featured.selector===last});
  if(changed){
    const root=featured?.selector||'home';
    // Keep the live cursor when Home previews the workspace already on screen.
    if(current?.root===root)return receive(current);
    host.postMessage({type:'observe',root});
  }
  paintControls();
}
function showHome(){
  close(false);
  hideHint();
  documents.refresh(true);
  view.disconnect();
  const current=!home&&!state.paused&&info?.root===state.root&&info;
  home={};
  $('#app').inert=true;
  $('#home').hidden=false;
  document.title='Propolis Workspace — Home';
  host.postMessage({type:'sessions'});
  followFeatured(current);
  $('#home button')?.focus();
}
function archive(type,root){
  if(transferring)return;
  transferring=true;
  transfer=type==='import'?'Importing project…':'Exporting project…';
  host.postMessage({type,root});
  paintControls();
}
function switchRoot(root){
  close();
  state.root=root;state.paused=false;
  const waiting=!!home||info?.selector!==root;
  if(home){
    const {frame}=home;
    home=false;
    $('#home').hidden=true;
    $('#app').inert=false;
    if(frame?.root===root)return receive(frame);
  }
  if(waiting)receive({type:'state',root,selector:root,data:null,connecting:true});
  host.postMessage({type:'observe',root});
}
function historyEntry(){
  return {id:requested(),pin:state.pin,mode:state.mode,mapMode:state.mapMode,proofId:state.proofId,
    goal:state.goal,top:readingPosition?.top??$('#document').scrollTop,
    left:readingPosition?.left??$('.lines')?.scrollLeft??0};
}
function navigate(id,mode='document',remember=true,goal,position){
  if(drawer)close(false);
  let mapMode=position?.mapMode??state.mapMode;
  if(mode==='map'&&!mapMode){
    mapMode=initialMap(index,id);
  }
  const proofId=position?.proofId||'';
  const pin=position?.pin;
  const overview=mode==='objective'||mode==='activity';
  if(state.mode===mode&&id===chosen()&&pin===state.pin&&remember&&goal===undefined&&
    (overview||mode==='document'&&$('.leaf.selected')&&!$('.leaf.selected').closest('.collapsed')))return;
  if(remember&&(id!==requested()||pin!==state.pin||state.mode!==mode||state.mapMode!==mapMode||state.proofId!==proofId)){
    past.push(historyEntry());
    if(past.length>120)past.shift();
    future.length=0;
  }
  if(goal!==undefined)state.goal=goal;
  else if(index.byId.get(id)?.kind==='statement')state.goal=id;
  state.inspect=id;
  state.pin=pin;
  state.mapMode=mapMode;
  state.proofId=proofId;
  state.mode=mode;
  resolveSelection();
  const item=index.byId.get(id);
  if(item&&!overview){
    followItem=true;
    if(!matching(item))clearFilters();
  }
  readingPosition=mode==='document'?position:null;
  render();
  if(mode==='map')view.press();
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
function paintControls(){
  if(home)return controls.render(state,{home:{...home,catalog,archive,open:switchRoot,transfer,transferring}});
  controls.render(state,{
    canExport:!!info?.selector&&!!data.root&&!transferring,
    headline:data.objective?[data.objective,info.observedProject,data.liveUnavailable?'Saved (live service unavailable)':data.saved&&'Saved'].filter(Boolean).join(' · '):'Select a workspace',
    canBack:past.length>0,canForward:future.length>0,
    filter:[state.area,state.type,state.status,state.agent&&agentName(state.agent)].filter(Boolean).join(' / '),
    goal:selected,multiple:goals.length>1,zoom:view.zoom,
    checks:index.checks,currentId:chosen(),menu:drawer?.trigger.dataset.menu,
    proofCount:index.route?.attempts.length,proofIndex:index.route?.attemptIndex
  });
}
function render(){
  hideHint();
  const focus=document.activeElement;
  // Drawer actions can have the same ID as buttons behind the drawer. Keep
  // keyboard focus in the pane that owned it before replacing any content.
  const focusPane=focus.closest('#sheet,#explorer,#document,header');
  const app=$('#app');
  app.classList.toggle('hide-left',!state.left);
  app.classList.toggle('nowrap',!state.wrap);
  sizeSidebar();
  $('#explorer').inert=!state.left;
  if(!painted)requestAnimationFrame(()=>app.classList.add('ready'));
  $('#notice').textContent=info.connecting?'Connecting…':info.unavailable?'Source unavailable. Reconnecting… Choose another workspace to switch.':data.fault||data.environmentWarning||
    (data.truncated?'Some earlier records are unavailable.':'');
  // Reuse the filtered index across navigation and page changes.
  const key=JSON.stringify([state.groupBy,state.area,state.type,state.agent,state.status]);
  if(index.list?.key!==key){
    if(index.list){
      pages.delete('activity');pages.delete('objective');
      for(const id of pages.keys())if(id.startsWith('groups:')||id.startsWith('rows:'))pages.delete(id);
      followItem=true;
    }
    const visible=items.filter(matching),groups=organize(visible,state.groupBy);
    index.list={key,visible,groups,tree:treeFor(groups)};
  }
  const mode=data.root?state.mode:'document';
  index.route=mode==='map'&&state.mapMode==='proof'&&items.length?
    proofRoute(index,data.root,requested(),state.proofId,documents.open):null;
  if(index.route){
    state.inspect=index.route.selection;
    state.goal=index.route.goalId;
    resolveSelection();
  }else if(mode==='map'&&!matching(index.byId.get(chosen())||{})){
    state.inspect=index.list.visible[0]?.id||'';
  }
  if(followItem&&data.root){
    revealItem(index.list.tree,requested(),expanded,pages);
    followItem=false;
  }
  explorer();
  if(mode==='document'&&!state.inspect)state.inspect=chosen()||'';
  const doc=$('#document');
  if(doc.className!==mode)view.disconnect();
  doc.className=mode;
  opened=mode==='document'?documents.open(index.byId.get(chosen()),state.pin):null;
  if(mode==='map'){
    renderMap(doc);
  }else{
    const content=mode==='activity'?activity():mode==='objective'?objective():documentPage(opened);
    updateSection(doc,content);
    if(readingPosition&&opened&&!opened.loading){
      doc.scrollTop=readingPosition.top;
      if($('.lines'))$('.lines').scrollLeft=readingPosition.left;
      readingPosition=null;
    }
  }
  if(drawer?.type==='search')matches($('#find').value);
  else if(drawer)showDrawer();
  paintControls();
  if(!focus.isConnected&&focusPane?.isConnected&&focus.dataset.act){
    const replacement=[...focusPane.querySelectorAll('[data-act]')].find(b=>
      b.dataset.act===focus.dataset.act&&b.dataset.id===focus.dataset.id&&b.dataset.revision===focus.dataset.revision);
    replacement?.focus({preventScroll:true});
  }
}
function clearFilters(){state.area=state.type=state.agent=state.status=''}
function matching(i){
  return matchesFilters(i,i.agent);
}
function matchesFilters(i,agent){
  return (!state.area||withinArea(i.area,state.area))&&(!state.type||kind(i)===state.type)&&
    (!state.agent||state.agent===agent)&&(!state.status||statusGroup(i)===state.status);
}
let moveSelection,moveNavigation;
const isExpanded=id=>Boolean(expanded.get(id)??(!index.list.tree.large||id==='objective'));
function folders(nodes,parent=''){
  return listPage(nodes,'groups:'+parent,node=>{
    const {id,name,path,count}=node;
    const byAgent=id.startsWith('agent:');
    const label=byAgent?agentName(name):name;
    const symbol=byAgent?avatar(name):icon(id==='objective'?'target':'folder',16);
    const group=button('group',icon('down',14)+symbol+'<span>'+esc(label)+'</span><small>'+count+'</small>',path,'folder',id);
    if(!isExpanded(id))return '<section class="tree-group collapsed">'+group+'</section>';
    return '<section class="tree-group">'+group+branch(node)+'</section>';
  },index.list.tree.folderSize);
}
function branch({id,rows,children}){
  const byAgent=id.startsWith('agent:');
  const files=listPage(rows,'rows:'+id,i=>{
    const title=sidebarTitle(i),status=stage(i);
    const detail=[!byAgent&&i.agent,kind(i),dependentLabel(i),byAgent&&workArea(i)].filter(Boolean).join(' · ');
    const signal=status==='saved'?tagName(i):statusName(status);
    const caption='<span class="entry"><strong>'+esc(title)+'</strong><small>'+esc(detail)+'</small>'+
      (signal?'<small class="signal '+mood(status)+'">'+esc(signal)+'</small>':'')+'</span>';
    const hint=[title,detail,statusName(status),tagName(i)].filter(Boolean).join(' · ');
    return button('inspect',fileIcon(i)+caption,hint,'leaf',i.id);
  });
  const subareas=children.length?folders(children,id):'';
  return '<div class="branch"><div>'+subareas+files+'</div></div>';
}
function setFolders(nodes,open){
  if(!nodes.length)return;
  const {tree}=index.list,root=$('#folders');
  for(const node of nodes)expanded.set(node.id,open);
  const done=transitionFolders(root,new Set(nodes.map(n=>n.id)),open,id=>branch(tree.byId.get(id)));
  // A lookup that finishes mid-transition can reuse this tree.
  root._last=folders(tree.roots);
  syncTree();
  paintControls();
  if(!open)done.then(paintControls);
}
function explorer(){
  const action=(act,label,ico)=>button(act,icon(ico,17)+'<span>'+esc(label)+'</span>',label,'navitem');
  const filter=state.type||state.agent||state.area||state.status;
  const folder=folders(index.list.tree.roots);
  const panel=$('#explorer');
  updateSection(panel,`<div class="brand"><button data-act="home" aria-label="Propolis home" data-tip="All sessions"><img src="mark.svg" width="20" height="25" alt="">Propolis</button>${slot('brand')}</div>
    <nav><div class="selection" data-slot="sidebar" id="nav-selection" aria-hidden="true"></div>
      ${slot('search')}
      ${action('objective','Objective','target')}${action('activity','Activity','history')}
    </nav>
    <div class="tree-heading"><span>Workspace</span>${slot('tree')}</div>
    ${slot('grouping')}
    <div id="filter" data-slot="filter"></div>
    <div class="tree"><div class="tree-body"><div id="tree-selection" class="selection" data-slot="sidebar" aria-hidden="true"></div><div id="folders"></div></div></div>
    <div class="sidebar-foot" data-slot="foot"></div>`);
  const active=$('nav [data-act="'+state.mode+'"]');
  for(const row of document.querySelectorAll('nav .navitem')){
    row.classList.toggle('selected',row===active);
    if(row===active)row.setAttribute('aria-current','page');
    else row.removeAttribute('aria-current');
  }
  moveNavigation??=followSelection($('#nav-selection'));
  moveNavigation(active);
  updateSection($('#folders'),folder||(filter?'<p>No matching documents.</p>'+button('clear','Clear filters','Clear filters','small'):
    '<p>'+(!data.root?'Choose a workspace to see its files.':data.saved?'No files were recorded.':'New notes and proofs will appear here.')+'</p>'));
  syncTree();
}
function syncTree(){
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
  moveSelection??=followSelection($('#tree-selection'));
  for(const folder of document.querySelectorAll('#folders .folder')){
    folder.setAttribute('aria-expanded',String(isExpanded(folder.dataset.id)));
  }
  moveSelection($('.leaf.selected'));
}

function requested(){
  return state.inspect||selected?.id||items[0]?.id;
}
function chosen(){
  return index.route?.id??requested();
}
function selectStep(id){
  const route=index.route;
  navigate(id,'map',true,route?.goalId,{proofId:route?.proof?.id});
}
function readStep(){
  navigate(chosen(),'document',true,undefined,{pin:index.route?.steps.get(chosen())?.item.revision,
    proofId:index.route?.proof?.id,top:0,left:0});
}
function mapCard(model,id,relation){
  const step=model.route?.steps.get(id);
  const i=step?.item??model.byId.get(id),status=step?.status??stage(i),name=itemName(i);
  const who=i.agent?agentName(i.agent):'';
  const count=step?0:model.network.near.get(id).size;
  const role=[kind(i),recordId(i)].filter(Boolean).join(' · ');
  const detail=step?'r'+i.revision:dependentLabel(i);
  const label=[name,role,detail,workArea(i),who,statusName(status),tagName(i),relation].filter(Boolean).join(' · ');
  const degree=step||i.kind==='statement'?esc(detail):count?icon('map',13)+count:'';
  const counter=degree?'<span class="degree">'+degree+'</span>':'';
  const signal=status==='saved'&&i.tag?tagName(i):statusName(status);
  const html='<span class="node-kind">'+fileIcon(i)+
    '<span>'+esc(role)+'</span>'+counter+'</span><strong>'+esc(name)+'</strong>'+
    '<span class="node-meta">'+(who?avatar(i.agent,model)+'<span>'+esc(who)+'</span>':'')+
    '<small class="'+mood(status)+'">'+esc(signal)+'</small></span>'+
    (relation?'<span class="node-relation">'+esc(relation)+'</span>':'');
  return {html,label};
}
function homeMap(snapshot){
  return plane=>{
    if(!plane)return;
    const model=snapshot===data?{...index,route:null}:workspaceIndex(snapshot);
    model.network??=mapConnections(model);
    const viewport=mapViewport();
    const groups=model.list?.visible.length===model.items.length?model.list.groups:organize(model.items,state.groupBy);
    viewport.show(plane,{groups,id:snapshot.root,links:model.network.links,card:mapCard.bind(null,model)});
    return viewport.disconnect;
  };
}
function renderMap(doc){
  const {visible,groups,key}=index.list;
  const route=index.route,focus=state.mapMode==='links';
  if(!route&&!visible.length){
    view.disconnect();
    updateSection(doc,'<article class="empty">'+icon('map',28)+'<h1>'+
      (items.length?'No matching documents':'No documents to map')+'</h1>'+
      (items.length?button('clear','Clear filters','Clear filters','small'):'Proofs and their inputs will appear here as agents write.')+'</article>');
    return;
  }
  const network=route??(index.network??=mapConnections(index));
  const id=chosen(),count=network.near.get(id)?.size||0;
  updateSection(doc,`<div class="map-bar">${slot('map-mode')}${slot('proof-routes')}${slot('map')}</div>
    <div id="plane" tabindex="0" aria-label="Research map. Arrow keys pan, plus and minus zoom, zero fits the map. Select a card to trace its links."><div class="map-layer"></div></div>
    <div class="map-caption" role="status"></div>${slot('zoom')}`);
  const direction=route?'Input → proof → conclusion':'Document → reference';
  const summary=route?route.caption:focus?
    (count?count+' linked document'+(count===1?'':'s'):'No direct links for this document'):
    visible.length+' of '+items.length+' documents · '+(state.groupBy==='agent'?'By agent':'By work area');
  $('.map-caption').textContent=network.links.length&&(!focus||count)?direction+' · '+summary:summary;
  view.show($('#plane'),{groups,by:state.groupBy,id,focus,card:mapCard.bind(null,index),
    filter:route?'proof:'+(route.proof?.id||route.goalId):key,links:network.links,nodes:route?.nodes});
}

function inspector(){
  updateSection($('.inspector-scroll'),`<div id="summary"></div>
    <div id="checks" data-slot="checks"></div><div id="dependencies"></div>
    <div id="people"><div id="agent-selection" class="selection" data-slot="sidebar" aria-hidden="true"></div>
    <div id="contributors"></div></div>`);
  const current=index.byId.get(chosen());
  const {attention,running,open,checked,counts}=index.summary;
  const heading=(name,n)=>'<h3>'+esc(name)+(n==null?'':'<small>'+n+'</small>')+'</h3>';
  const section=body=>body?'<section>'+body+'</section>':'';
  const overview=data.root?`<div class="overview">
    <span><strong>${items.length}</strong>Files</span><span><strong>${checked}</strong>Checked</span>
    <span><strong>${running.length}</strong>Running</span></div>`:'';
  updateSection($('#summary'),section((selected?slot('goal'):'')+overview));
  const otherProofs=index.route&&!index.route.proof?items.filter(i=>i.kind==='proof'):[];
  // The statement picker stays above everything that changes on selection.
  index.checks=[['Open statements',open],['Needs attention',attention],['In progress',running],['Other proofs',otherProofs]]
    .filter(([,rows])=>rows.length).map(([name,all])=>{
      const {rows,total,pager}=page(all,'checks:'+name,pages,6);
      return {name,total,pager,rows:rows.map(item=>({
        id:item.id,title:sidebarTitle(item),kind:item.isRoot?'objective':item.kind,status:statusName(stage(item))
      }))};
    });
  const detail=current&&state.mode==='map'&&!index.route?
    '<div class="map-detail"><h3>'+esc(sidebarTitle(current))+'</h3><p>'+
    esc([kind(current),dependentLabel(current),workArea(current),current.agent&&agentName(current.agent),statusName(stage(current)),tagName(current)].filter(Boolean).join(' · '))+
    '</p></div>':'';
  const step=index.route?.steps.get(current?.id);
  updateSection($('#dependencies'),step?section(proofDetail(step)):
    current?section(detail+connections(opened?.pinnedRevision?opened:current)):'');
  const marker=$('#agent-selection');
  const pageSize=12;
  if(state.agent&&marker.agent!==state.agent&&index.avatarIndex.has(state.agent)){
    pages.set('contributors',Math.floor(index.avatarIndex.get(state.agent)/pageSize));
  }
  marker.agent=state.agent;
  updateSection($('#contributors'),agents.length?section(heading('Contributors',agents.length)+listPage(agents,'contributors',agent=>
    button('agent',avatar(agent)+'<span>'+esc(agentName(agent))+'</span><small>'+(counts.get(agent)??0)+'</small>',
      'Filter by '+agentName(agent),'contributor',agent),pageSize)):
    '<div class="empty">'+icon('agents',24)+'<strong>Agent activity</strong>Checks and dependencies will appear as agents work.</div>');
  for(const row of document.querySelectorAll('.contributor')){
    const active=row.dataset.id===state.agent;
    row.classList.toggle('selected',active);
    row.setAttribute('aria-pressed',String(active));
  }
  marker.follow??=followSelection(marker);
  marker.follow($('.contributor.selected'));
}
function proofDetail({id,item,status,relation}){
  const route=index.route;
  const meta=[relation||kind(item),'r'+item.revision,item.agent,statusName(status)].filter(Boolean).join(' · ');
  function branch(title,key,other){
    const links=route.links.filter(link=>link[key]===id);
    if(!links.length)return '';
    return '<h3>'+title+'</h3>'+listPage(links,key+':'+id,link=>{
      const step=route.steps.get(link[other]),i=step.item;
      const label=link.stale?'Stale':link.assumption?'Assumption':link.declared?'Declared':'r'+i.revision;
      return button('map-select',fileIcon(i)+'<span>'+esc(sidebarTitle(i))+'</span><small>'+esc(label)+'</small>',
        sidebarTitle(i)+' · '+label,'reference',i.id);
    },12);
  }
  const research=connections(index.byId.get(id));
  return '<div class="map-detail"><h3>'+esc(sidebarTitle(item))+'</h3><p>'+esc(meta)+'</p></div>'+
    branch('Depends on','to','from')+branch('Leads to','from','to')+
    (research?'<details class="research"><summary>Research'+(item!==index.byId.get(id)?' · latest revision':'')+'</summary>'+research+'</details>':'');
}
function connections(i){
  const historical=i.pinnedRevision&&i.revision!==index.byId.get(i.id)?.revision;
  const inputs=historical?(i.links||[]):index.inputs.get(i.id)||[];
  const uses=historical?[]:index.uses.get(i.id)||[];
  function ref(link){
    const {id,revision,stale,rel,pinned}=link;
    const item=index.byId.get(id);
    if(!item)return '<p class="flag">Missing input</p>';
    const relation=stale?'Stale':pinned?'Pinned':rel?.replaceAll('_',' ')||agentName(item.agent);
    const label=revision?relation+' r'+revision:relation;
    return referenceButton(link,item,'reference'+(stale?' outdated':''),(name,current)=>
      (current?fileIcon(item):icon('history',16))+'<span>'+name+'</span><small>'+esc(label)+'</small>'+icon('right',14),
      sidebarTitle(item));
  }
  return (inputs.length?'<h3>References</h3>'+listPage(inputs,'inputs:'+i.id,ref,12):'')+
    (uses.length?'<h3>Referenced by</h3>'+listPage(uses,'uses:'+i.id,id=>ref({id,rel:
      index.inputs.get(id).filter(x=>x.id===i.id&&!x.stale).map(x=>x.rel).filter(Boolean).join(' · ')}),12):'');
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
  if(i.loading)return '<div class="document-loading" role="status" aria-label="Loading document">'+
    '<i></i><i></i><i></i><i></i></div>';
  const retry=i.unavailable||i.changed?button('reload','Retry','Reload this revision','small'):'';
  if(i.unavailable)return '<p class="flag">This revision is unavailable.</p>'+retry;
  const diagnostic=diagnostics(i);
  const note=i.kind==='document'||i.kind==='statement';
  const label=i.kind==='program'?language(i):'Lean 4';
  const text=String(i.content??'');
  const claim=i.kind==='program'&&(i.witnessText!=null||i.tag==='counterexample')&&i.links?.find(link=>link.rel==='input');
  return `${i.stale?'<p class="flag">An input changed. This item is stale.</p>':''}
    ${i.changed?'<p class="flag">The receipt does not match this view. Showing the selected revision.</p>'+retry:''}
    ${claim?'<h3>Tested statement</h3>'+referenceButton(claim,index.byId.get(claim.id),'small'):''}
    ${i.scope?'<h3>Scope</h3>'+prose(i.scope,index.byId,i.links):''}
    ${i.witnessText!=null?'<h3>Witness</h3><pre>'+esc(i.witnessText)+'</pre>':''}
    ${i.modules?.length?'<h3>Modules</h3><p>'+list(i.modules)+'</p>':''}
    ${text&&text!==i.formal?`<section class="editor">${note?prose(text,index.byId,i.links,i.title):
      `<div class="editorbar">${fileIcon(i)}<span>${esc(label)}</span>${slot('code',i.id)}</div>${renderSource(text,i.language||'lean')}`}</section>`:''}
    ${i.previouslyChecked&&!i.stale&&statusGroup(i)!=='Checked'?'<p class="flag">This revision passed an earlier check. Recheck it in this session to confirm.</p>':''}
    ${i.result?.output?`<h3>${i.archived?'Archived output':'Output'}</h3><pre>${esc(i.result.output)}</pre>`:''}
    ${i.check?.info?.length?'<h3>Lean output</h3><pre>'+esc(i.check.info.map(m=>m.text).join('\n'))+'</pre>':''}
    ${i.check?.goals?.length?'<h3>Open goals</h3><pre>'+esc(i.check.goals.join('\n\n'))+'</pre>':''}
    ${diagnostic?'<h3>Diagnostic</h3><pre>'+esc(diagnostic)+'</pre>':''}
    ${i.check?.exports?.length?'<h3>Exports</h3><p>'+list(i.check.exports)+'</p>':''}
    ${objectiveReview(i)}
    ${evidence(i)}`;
}
function objectiveReview({objectiveReview:review,title,content,formal}){
  if(!review)return '';
  const {opening,acceptedRevision}=review;
  const original=opening.title===title&&opening.text===content?'':'<h3>Opening question</h3>'+
    prose([opening.title,opening.text].filter(Boolean).join('\n\n'),index.byId);
  const changes=review.changes.filter(c=>c.previous).map(c=>
    '<h3>Revision '+esc(c.to)+'</h3><p>'+esc(c.review.join(', '))+'</p>'+
    (c.previous===c.formal?'':'<pre>'+esc(c.previous)+'\n\u2193\n'+esc(c.formal)+'</pre>')).join('');
  if(!original&&!changes)return '';
  return original+changes+(acceptedRevision?'<p>Statement accepted at revision '+esc(acceptedRevision)+'.</p>':
    formal?'<p class="flag">Revised statement awaiting review.</p>':'')+'<p>'+esc(review.correspondence)+'</p>';
}
function evidence(i){
  const verification=i.kind==='proof'&&i.check?.verification,env=i.result?.environment;
  if(!verification&&!env)return '';
  const rows=verification?[
    ['Scope','Formal theorem only. Review the translation of the question.'],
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
  const root=index.byId.get(data.root);
  const all=index.list.overview??=index.list.groups.filter(g=>g.id!=='objective')
    .flatMap(group=>group.rows.map(item=>({group,item})));
  let last;
  const sections=listPage(all,'objective',({group,item:i})=>{
    const title=last===group?'':'<h3>'+esc(group.name)+' · '+group.rows.length+'</h3>';
    last=group;
    const meta=[kind(i),recordId(i),i.agent&&agentName(i.agent),tagName(i)].filter(Boolean).join(' · ');
    return title+button('inspect',fileIcon(i)+'<span><strong>'+esc(itemName(i))+'</strong><small>'+esc(meta)+
      '</small></span>'+chip(stage(i)),itemName(i),'event',i.id);
  });
  return `<article><div class="titleline"><h1>Objective</h1>${root?chip(stage(root)):''}</div>
    <div class="proposition">${prose(data.objective||'No objective yet.',index.byId)}</div>
    ${root?slot('open-goal',data.root):''}${sections}</article>`;
}
function workspaceList(prefix='waiting:'){
  const today=date(new Date());
  const entry=row=>{
    const updated=date(row.updated);
    const when=updated===today?time(row.updated):updated;
    const details=[row.project,row.agent,when].filter(Boolean).join(' · ');
    return link('root',row.selector,row.title||row.project,details,row.selector===info.selector);
  };
  return workspaceSections(catalog).map(([title,rows])=>'<h3>'+title+'</h3>'+listPage(rows,prefix+title,entry)).join('');
}
function documentPage(i){
  if(!data.root){
    if(info.connecting)return '';
    const list=workspaceList();
    return list?'<article><h1>Workspaces</h1>'+list+'</article>':
      `<article class="empty">${icon('workspace',28)}<h1>Waiting for ${esc(info.observedProject||'a session')}</h1>
      <p>Ask your agent to use Propolis. Its workspace will appear here automatically.</p></article>`;
  }
  if(!i)return `<article class="empty">${icon('workspace',28)}<h1>${data.saved?'No saved documents':'Workspace ready'}</h1>
    <p>${esc(data.objective||(data.saved?'This workspace has no recorded proofs, notes or experiments.':'New proofs, notes and experiments will appear here.'))}</p>
    ${button('sessions','Choose workspace','Choose workspace','small')}</article>`;
  const focus=i.formal||i.proposition;
  return `<article><div class="titleline"><h1>${headingText(itemName(i))}</h1>
    ${i.kind==='document'&&i.content?slot('note',i.id):''}</div>
    <div class="meta">${chip(stage(i))}
      <span>${esc(kind(i))}</span>
      ${workArea(i)?button('area-filter',icon('folder',15)+esc(i.area),'Filter by '+i.area,'by',i.area):''}
      ${i.tag?'<span>'+esc(tagName(i))+'</span>':''}
      ${i.agent?button('agent',icon('agent',15)+esc(agentName(i.agent)),'Filter by agent','by',i.agent):''}
      ${/^[@#]/.test(i.id)?'<span>'+esc(i.id)+'</span>':''}
      ${i.revision>1||i.pinnedRevision?'<span>Revision '+esc(i.revision)+'</span>':''}
      ${i.pinnedRevision?button('inspect','View latest','View latest revision','small',i.id):''}
      ${i.check?.elapsedMs!=null?'<span>'+esc(i.check.elapsedMs)+' ms</span>':''}
      ${i.updated?'<time title="'+esc(date(i.updated))+'">'+esc(time(i.updated))+'</time>':''}</div>
    ${focus?`<section class="focus"><h3>Statement</h3><div class="math">${esc(focus)}</div></section>`:''}
    ${i.isRoot&&i.revised?'<p class="flag">This Lean statement differs from the original target. The original objective remains open.</p>':''}
    ${sourceBlock(i)}</article>`;
}
function activity(){
  const events=index.events??=activityEvents(data,index);
  const log=state.reverse?events.toReversed():events;
  let day='';
  const rows=listPage(log.filter(e=>matchesFilters(e.item??{},e.who)),'activity',e=>{
    const d=date(e.at),heading=day!==d?'<h3>'+esc(d)+'</h3>':'';
    day=d;
    const label=statusName(e.status),title=e.title||(e.item?itemName(e.item):label);
    const detail='<time>'+esc(time(e.at))+'</time><span><strong>'+esc(title)+'</strong><small>'+esc(label)+'</small></span><span>'+esc(agentName(e.who))+'</span>';
    return heading+(e.item?referenceButton(e,e.item,'event',()=>detail):'<div class="event">'+detail+'</div>');
  });
  return '<article><div class="titleline"><h1>Activity</h1>'+slot('sort')+'</div>'+
    (rows||'<p class="quiet">No activity to display.</p>')+'</article>';
}

function matches(query){
  const term=query.trim(),results=$('#matches');
  if(query!==results._query){
    pages.delete('matches');
    results.scrollTop=0;
    results._query=query;
  }
  if(term.length>512||[...term].length>256){
    documents.find('');
    $('#count').textContent='Use at most 256 characters.';
    return updateSection(results,'');
  }
  const page=documents.find(data.root?term:'');
  const search=searchFor(term),rows=[];
  // The service ranks source, notation and output matches. Also keep local
  // labels searchable, including display names for statuses and kinds.
  const ranked=new Map();
  for(const hit of page?.hits??[]){
    const item=index.byId.get(hit.id);
    if(item&&item.revision===hit.revision&&item.status===hit.status)ranked.set(item,hit);
  }
  for(const item of items)if(!ranked.has(item))ranked.set(item,null);
  for(const [i,remote] of ranked){
    const name=itemName(i);
    const meta=[kind(i),i.agent&&agentName(i.agent),i.area,statusName(stage(i)),i.id].filter(Boolean).join(' · ');
    const hit=term&&search(name,meta,remote?.snippet,i.scope,i.tag,i.name,i.language);
    if(term&&!hit&&!remote)continue;
    rows.push({i,hit,remote,name,meta});
  }
  const status=page===undefined?'Searching…':
    term&&page===null&&items.length?'Source search unavailable. Showing local matches.':
    page?.total>page?.hits?.length?'Showing the first '+page.hits.length+' source matches and local matches.':'';
  $('#count').textContent=status||rows.length.toLocaleString()+(rows.length===1?' result':' results');
  const html=listPage(rows,'matches',({i,hit,remote,name,meta})=>{
    const excerpt=hit?.excerpt||esc(remote?.snippet);
    const snippet=excerpt?`<small class="excerpt">${excerpt}</small>`:'';
    return button('inspect',`<span class="link-label"><strong>${hit?.title??esc(name)}</strong><small>${hit?.description??esc(meta)}</small>${snippet}</span>`,name,'link',i.id);
  });
  updateSection(results,html||(status?'':items.length?'<p>No matches. Try another term or a document ID.</p>':'<p>No documents in this workspace yet.</p>'));
}

function link(act,id,name,desc='',active=false){
  return button(act,`<span class="link-label"><strong>${esc(name)}</strong>${desc?`<small>${esc(desc)}</small>`:''}</span>${icon(active?'check':'right',17)}`,
    [name,desc,active&&'Selected'].filter(Boolean).join(' · '),'link'+(active?' current':''),id);
}
const sheet=$('#sheet');
function arrange(){
  const {type}=drawer;
  sheet.dataset.view=type;
  showDrawer();
  if(type==='search')matches('');
  paintControls();
  $('.pane-content').scrollTop=0;
  if(type==='search')$('#find').focus({preventScroll:true});
  else if(type==='sessions'&&sheet.querySelector('[data-act=root]')){
    const current=sheet.querySelector('.link.current')||sheet.querySelector('[data-act=root]');
    current.focus({preventScroll:true});
    current.scrollIntoView({block:'nearest'});
  }else $('#detail [data-act=close]')?.focus({preventScroll:true});
}
function show(type,id='',trigger){
  if(type==='search'&&drawer?.type==='search')return $('#find').focus();
  if(type==='sessions'){
    for(const [title,rows] of workspaceSections(catalog)){
      const current=rows.findIndex(row=>row.selector===info.selector);
      pages.set('picker:'+title,Math.floor(Math.max(current,0)/pageSize));
    }
    host.postMessage({type:'sessions'});
  }
  const nested=drawer&&sheet.contains(trigger);
  if(nested)paneHistory.push(drawer);
  else{
    paneHistory=[];
    if(!trigger?.dataset.menu)trigger=$('.project');
  }
  drawer={type,id,trigger:nested?drawer.trigger:trigger};
  arrange();
}
function close(restore=true){
  if(!drawer)return;
  const {trigger,type}=drawer;
  if(type==='search')documents.find('');
  drawer=null;paneHistory=[];
  // Retain the contents through Moerat's closing animation. Recreate them
  // on the next open so input values and pending searches never carry over.
  $('#detail')._last=null;
  paintControls();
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
    case 'sessions':
      title='Workspaces';
      body=workspaceList('picker:')||'<p class="quiet">No workspaces yet. New sessions appear here automatically.</p>';
      break;
    case 'goals':
      title='Statements';
      body=listPage(goals,'goals',x=>link('choose',x.id,itemName(x),statusName(stage(x)),x.id===selected?.id));
      break;
    case 'filters':
      title='Filter workspace';
      const byArea=state.groupBy==='area'&&index.list.visible.length===items.length;
      const areas=index.areaOptions??=[...(byArea?index.list.tree:treeFor(organize(items))).byId.values()]
        .filter(node=>node.id.startsWith('area:')).map(node=>node.path);
      function options(title,act,values,active){
        if(!values.length)return '';
        const {rows,pager}=page(values,'filter:'+act,pages,16);
        const same=value=>act==='area-filter'?value.toLowerCase()===active.toLowerCase():value===active;
        return '<h3>'+title+'</h3><div class="options">'+['',...rows].map(value=>
          button(act,esc(value||'All'),value||'All','small'+(same(value)?' applied':''),value)
        ).join('')+'</div>'+pagerMarkup(pager);
      }
      body=options('Work area','area-filter',areas,workArea(state))+
        options('Status','status',[...new Set(items.map(statusGroup))].sort(),state.status)+
        options('Item type','type',[...new Set(items.map(kind))],state.type)+
        options('Agent','agent-filter',agents,state.agent)+
        button('clear','Reset filters','Reset filters','plain under')+button('close','Done','Done','small applied done');
      break;
    case 'settings':
      title='View settings';
      body='<div class="preferences" data-slot="preferences"></div>'+link('info','','Workspace details')+link('sessions','','Switch workspace')+
        '<p class="quiet">The live updates switch pauses this view. Proof work continues in Propolis.</p>';
      break;
    case 'info':
      title='Workspace details';
      body='<p>Only a current Lean certificate proving or refuting the full original objective without open assumptions resolves it. Checked includes individual Lean results and statements. Experiments supply evidence.</p><p>Open a flagged item to read diagnostics. Select a stale input to inspect its latest revision.</p><p>Select a work area to include its subareas. Open statements are separate from failed checks. Statements show how many records depend directly on them. Citations and frozen inputs do not affect this count.</p><p>Workspace maps filtered records. Arrows point to references. Coral dashes mark stale inputs. Connections shows all direct links.</p>'+
        '<p>Proof reads downward from helpers to a conclusion. Solid lines trace the checked Lean proof. Dots mark assumptions. Dashed lines show declared inputs or an earlier check. Use the arrows to compare attempts.</p>'+
        '<p>Select a step and choose Read document to see its exact revision. Expand Research in Details for related work.</p>'+
        '<p>Drag or scroll to pan. Hold Ctrl while scrolling to zoom. Press 0 to fit the map.</p>';
      break;
  }
  if(type==='info')body='<div class="inspector-scroll"></div><details class="help"><summary>Help</summary>'+body+'</details>';
  const node=$('#detail');
  const scroll=node.querySelector('.pane-content')?.scrollTop||0;
  const html=`<div class="bar">${paneHistory.length?slot('back'):''}<h2 id="pane-title">${esc(title)}</h2>${slot('close')}</div><div class="pane-content">${body}</div>`;
  updateSection(node,html);
  if(type==='info')inspector();
  node.querySelector('.pane-content').scrollTop=scroll;
}


document.addEventListener('click',async e=>{
  const b=e.target.closest('[data-act]');
  if(!b||!info||b.disabled)return;
  const {act,id=''}=b.dataset;
  if(act==='home')return showHome();
  if(drawer&&!sheet.contains(b))close(false);
  switch(act){
    case 'close':return close();
    case 'back':drawer=paneHistory.pop();return arrange();
    case 'prev':return travel(past,future);
    case 'next':return travel(future,past);
    case 'root':return switchRoot(id);
    case 'export':return archive('export',info.selector);
    case 'choose':return navigate(id,'document',true,id);
    case 'inspect':{
      if(state.mode!=='map'||drawer&&drawer.type!=='info')return navigate(id);
      if(index.route&&!['statement','proof'].includes(index.byId.get(id)?.kind)){
        if(index.route.steps.has(id))return selectStep(id);
        return navigate(id,'map',true,undefined,{mapMode:'links'});
      }
      return navigate(id,'map');
    }
    case 'pinned':return navigate(id,'document',true,undefined,{pin:Number(b.dataset.revision),top:0,left:0});
    case 'map-select':return selectStep(id);
    case 'proof-prev':
    case 'proof-next':{
      const route=index.route;
      const attempt=route?.attempts[route.attemptIndex+(act==='proof-next'?1:-1)];
      if(attempt)return navigate(attempt.id,'map',true,route.goalId,{proofId:attempt.id});
      return;
    }
    case 'read':return readStep();
    case 'objective':
    case 'activity':return navigate(chosen(),act);
    case 'in':return view.scale(1.2);
    case 'out':return view.scale(1/1.2);
    case 'fit':return view.fit();
    case 'page-prev':
    case 'page-next':{
      const research=$('.research')?.open;
      pages.set(id,Number(b.dataset.page));
      render();
      if(research&&$('.research'))$('.research').open=true;
      const first=$('[data-page-list="'+CSS.escape(id)+'"] button');
      first?.focus({preventScroll:true});
      first?.scrollIntoView({block:'nearest'});
      if(id==='matches')$('#matches').scrollTop=0;
      if(id==='objective'||id==='activity')$('#document').scrollTop=0;
      return;
    }
    case 'group':return setFolders([index.list.tree.byId.get(id)],!isExpanded(id));
    case 'fold':{
      const {tree}=index.list;
      const nodes=tree.large?page(tree.roots,'groups:',pages,tree.folderSize).rows:[...tree.byId.values()];
      return setFolders(nodes,nodes.some(node=>!isExpanded(node.id)));
    }
    case 'agent':
      state.left=true;
      state.type=state.area=state.status='';state.agent=state.agent===id?'':id;
      return render();
    case 'left':
    case 'wrap':
    case 'reverse':{
      const key=act;
      if(key==='reverse')pages.delete('activity');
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
    case 'status':state.status=id;return render();
    case 'agent-filter':state.agent=id;return render();
    case 'reload':documents.refresh(true);return render();
    case 'copy':{
      const highlight=name=>b.querySelector('.icon path')?.setAttribute('d',paths[name]);
      try{
        if(opened?.id!==id||!opened.content)return;
        await navigator.clipboard.writeText(opened.content);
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

function keydown(e){
  if(home)return;
  if(!info)return;
  const key=e.key.toLowerCase();
  if(drawer&&key==='escape'){
    e.preventDefault();
    if(paneHistory.length){drawer=paneHistory.pop();return arrange()}
    return close();
  }
  if((e.ctrlKey||e.metaKey)&&key==='o'){
    e.preventDefault();return show('sessions','',$('.project'));
  }
  if(['arrowup','arrowdown'].includes(key)&&(drawer?.type==='sessions'||!drawer&&e.target.matches('[data-act=root]'))){
    const rows=[...(drawer?sheet:$('#document')).querySelectorAll('[data-act=root]')];
    const i=rows.indexOf(e.target);
    e.preventDefault();
    if(!rows.length)return;
    const down=key==='arrowdown';
    const start=down?0:rows.length-1;
    rows[i<0?start:(i+(down?1:-1)+rows.length)%rows.length].focus();
    return;
  }
  if(e.target.id==='find'){
    if(key==='enter'&&!e.isComposing){e.preventDefault();$('#matches button')?.click()}
    if(key==='arrowdown'){e.preventDefault();$('#matches button')?.focus()}
    return;
  }
  if(drawer?.type==='search'&&e.target.matches('#matches .link')&&['arrowup','arrowdown'].includes(key)){
    e.preventDefault();
    if(key==='arrowup')(e.target.previousElementSibling||$('#find')).focus();
    else (e.target.nextElementSibling||$('#matches [data-act=page-next]:enabled'))?.focus();
    return;
  }
  if(e.altKey&&key==='arrowleft')return travel(past,future);
  if(e.altKey&&key==='arrowright')return travel(future,past);
  if(key==='/'||e.ctrlKey&&key==='k'){e.preventDefault();return show('search','',$(state.left?'[data-menu=search]':'.project'))}
  if(e.ctrlKey&&(key==='b'||key==='j')){
    e.preventDefault();
    $(key==='b'?'[data-act=left]':'[data-menu=info]').click();
  }
}
// A rich panel owns input, paging and Escape. Keep menu typeahead from
// consuming search text and moving focus out of the field.
sheet.addEventListener('keydown',e=>{e.stopPropagation();keydown(e)});
document.addEventListener('keydown',keydown);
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
  if(snapshot.type==='home')return showHome();
  if(snapshot.type==='transfer'){
    if(!transferring&&!snapshot.message)return;
    transferring=false;
    transfer=snapshot.message;
    paintControls();
    if(!home&&transfer)feedback(transfer);
    return;
  }
  if(snapshot.type==='select')return switchRoot('');
  if(home&&snapshot.type==='lookup')return;
  if(snapshot.type==='lookup'){
    if(snapshot.generation!==generation||snapshot.selector!==info?.selector)return;
    if(documents.accept(snapshot)){
      render();
      notifyPainted();
    }
    return;
  }
  if(snapshot.type==='sessions'){
    catalog=snapshot;
    if(home)return followFeatured();
    if(info&&(drawer?.type==='sessions'||!data.root))render();
    return;
  }
  const root=home?home.featured?.selector:state.root;
  if(snapshot.type!=='state'||(!home&&state.paused)||snapshot.root!==root)return;
  if(snapshot.data?.document){
    const merged=mergeDocument(home?home.frame:info,snapshot);
    if(!merged){
      host.postMessage({type:'observe',root});
      return;
    }
    snapshot={...snapshot,data:merged};
  }
  if(home){
    home.frame=snapshot;
    home.preview=snapshot.data?.root&&snapshot.selector===root
      ?homeMap(snapshot.data)
      :null;
    return paintControls();
  }
  const transition=workspaceTransition(info,snapshot,state);
  if(!transition)return;
  info=snapshot;
  const previous=index;
  data=info.data||{root:null,records:[],events:[]};
  if(data.root&&info.selector&&get('last-session')!==info.selector)set('last-session',info.selector);
  documents.refresh(transition.refresh,info.selector);
  if(transition.switched){
    feedback('');
    lastSource=readingPosition=null;
    $('#document').scrollTop=0;
    if(drawer?.type!=='sessions')close();
    past.length=0;future.length=0;expanded.clear();pages.clear();followItem=true;
    clearFilters();
    Object.assign(state,{inspect:'',pin:undefined,mapMode:'',proofId:'',goal:'',mode:'document'});
    view.disconnect();
  }else if(opened&&!opened.loading){
    // A revision or job change can replace a long document with a short
    // loading view. Preserve its position until the new detail arrives.
    readingPosition??=historyEntry();
  }
  const activeLeaf=$('.leaf.selected');
  followItem||=!!activeLeaf&&!activeLeaf.closest('.collapsed');
  prepare();
  render();
  document.title=data.root&&info.observedProject?
    'Propolis Workspace — '+info.observedProject:'Propolis Workspace';
  if(!transition.refresh&&data.root&&!data.saved)changesSince(previous);
  notifyPainted();
}
function notifyPainted(){
  if(!painted&&!opened?.loading){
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
