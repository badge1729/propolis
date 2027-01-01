export {followSelection} from './motion.js';
import {createRoot} from 'react-dom/client';
import {createPortal,flushSync} from 'react-dom';
import {useCallback,useLayoutEffect,useRef,useState} from 'react';
import {bindLens} from './lens.js';
import {Home} from './home.jsx';
import {createSpring,springSet,springTo,stepSpring} from '@moerat/liquid-glass';
import {
  GlassScene,GlassSurface,GlassButton,GlassGroup,GlassHighlight,GlassToolbar,GlassToolbarButton,
  GlassMenu,GlassMenuTrigger,GlassMenuPopup,
  GlassSearchField,GlassCallout,GlassNotice,GlassSwitch,GlassSegmented,GlassSegmentedItem,
  preloadGlassEngine,useGlassScene
} from '@moerat/liquid-glass/react';

preloadGlassEngine();

// https://moerat.dev/liquid-glass — one shared scene, including controls
// portaled into the document, sidebar and floating panels.
const palette=getComputedStyle(document.documentElement);
const tintFor=name=>palette.getPropertyValue('--glass-'+name).trim();
const base=tintFor('base'),activeTint=tintFor('active'),pane=tintFor('pane');
const preferences=[['wrap','Wrap long lines'],['seconds','Show seconds'],['contrast','Reduce reflections']];

const rgba=hex=>hex.slice(1).match(/../g).map(byte=>parseInt(byte,16)/255);
const shapeTint={pill:rgba(base),lens:rgba(activeTint),thumb:rgba(activeTint)};
function useAmberLens(onLift){
  const scene=useGlassScene();
  const [node,ref]=useState(null);
  useLayoutEffect(()=>{
    if(!scene||!node)return;
    const surface=scene.surfaceOf(node.querySelector('[data-lg-switch-thumb]')||node);
    if(surface)return bindLens(surface,shapeTint,onLift);
  },[scene,node,onLift]);
  return ref;
}

function AmberSwitch({onCheckedChange,...props}){
  const ref=useAmberLens();
  const released=useRef(false);
  return <GlassSwitch {...props} ref={ref}
    onPointerDown={()=>{released.current=false}}
    onPointerUp={event=>{
      released.current=event.currentTarget.querySelector('[data-lg-switch-thumb]').hasAttribute('data-lg-surface');
    }}
    onClick={event=>{
      // Pointer release already committed the gesture. WebView2 can
      // deliver its matching click after the library's zero-delay guard.
      if(released.current&&event.detail>0)event.preventDefault();
      released.current=false;
    }}
    // Moerat restores the last controlled value at the end of release.
    // Commit after that restore so our synchronous render wins.
    onCheckedChange={checked=>queueMicrotask(()=>onCheckedChange(checked))}/>;
}

function AmberSegments({label,value,onChange,children}){
  const [lifted,setLifted]=useState(false);
  const ref=useAmberLens(setLifted);
  return <GlassSegmented ref={ref} kind="radio" value={value}
    onValueChange={onChange} labelsInGlass={lifted} tint={base} aria-label={label}>
    {children}
  </GlassSegmented>;
}

function SceneTools({bridge}){
  const scene=useGlassScene();
  const [anchor,setAnchor]=useState(null);
  const [message,setMessage]=useState('');
  useLayoutEffect(()=>{
    bridge.setAnchor=setAnchor;
    bridge.setMessage=setMessage;
    if(scene)scene.drawn().then(bridge.ready);
  },[bridge,scene]);
  return <>
    {anchor&&createPortal(
      <GlassCallout className="hint-face" pointAt={anchor} tint={pane} radius={11}>
        <span>{anchor.dataset.tip}</span>
      </GlassCallout>,document.getElementById('hint'))}
    {message&&createPortal(
      <GlassNotice tint={pane}>{message}</GlassNotice>,document.getElementById('feedback'))}
  </>;
}

function searchInput(input){
  if(input){
    input.id='find';
    input.autocomplete='off';
  }
}

export function mountControls(element,{paths,changeView,changeGrouping,changeMap,follow,toggle,matches,menuChange}){
  const root=createRoot(element);
  const bridge={};
  const ready=new Promise(resolve=>{bridge.ready=resolve});
  const sheet=document.getElementById('sheet'),dock=sheet.parentNode;

  // Keep one live content tree. Moerat owns placement, trigger morphing and
  // dismissal, including the interval when the previous menu is closing.
  function Menu({name,open,align,side,children,...props}){
    const trigger=useRef(null),host=useRef(null);
    const mount=useCallback(node=>{
      host.current=node;
      node.append(sheet);
      return ()=>{if(node.contains(sheet))dock.append(sheet)};
    },[]);
    useLayoutEffect(()=>{
      if(open&&host.current&&!host.current.contains(sheet))host.current.append(sheet);
    },[open]);
    return <GlassMenu open={open} onOpenChange={value=>menuChange(trigger.current,value)}>
      <GlassMenuTrigger {...props} ref={trigger} data-menu={name} tint={props.render?undefined:base}>{children}</GlassMenuTrigger>
      <GlassMenuPopup container={document.getElementById('app')} className="workspace-menu" data-origin={name}
        tint={pane} radius={22} maxHeight={Infinity} align={align} side={side}
        alignOffset={name==='info'?-7:side==='top'||name==='search'?-3:0} aria-labelledby="pane-title">
        <div ref={mount}/>
      </GlassMenuPopup>
    </GlassMenu>;
  }

  function Icon({name,size=18}){
    return <svg className="icon" width={size} height={size} viewBox="0 0 24 24" fill="none"
      stroke="currentColor" strokeLinecap="round" strokeLinejoin="round" strokeWidth="1.75" aria-hidden="true">
      <path d={paths[name]}/>
    </svg>;
  }
  function Tool({act,icon,label,tip=label,item=false,id='',...props}){
    const Button=item?GlassToolbarButton:GlassButton;
    return <Button {...(item?{}:{className:'iconbtn',tint:base})}
      data-act={act} data-id={id} data-tip={tip} aria-label={label} {...props}>
      <Icon name={icon}/>
    </Button>;
  }
  function Footer({menu,canExport}){
    const [expanded,setExpanded]=useState(false);
    const scene=useGlassScene(),group=useRef(null),spring=useRef(createSpring(0));
    // Moerat Morph geometry. Keep a fixed footprint so folding never moves the file tree.
    useLayoutEffect(()=>{
      const motion=spring.current,target=Number(expanded),style=group.current.style;
      function draw(){
        const p=Math.max(0,Math.min(1,motion.value));
        const fade=Math.max(0,Math.min(1,(p-.25)*2));
        style.setProperty('--fold',1-p);
        style.setProperty('--reveal',fade*fade*(3-2*fade));
      }
      if(!scene||scene.error||scene.reducedMotion){
        springSet(motion,target);
        return draw();
      }
      if(!motion.active&&motion.value===target)return;
      springTo(motion,target,{response:expanded ? .46 : .42,dampingRatio:.91});
      let last=performance.now();
      return scene.animate(now=>{
        if(!motion.active)return false;
        stepSpring(motion,Math.max(0,now-last)/1000);
        last=now;
        draw();
        return motion.active;
      },{movesLayout:true});
    },[expanded,scene]);
    const label=expanded?'Collapse tools':'Expand tools';
    return <GlassGroup ref={group} className="sidebar-tools" role="group" aria-label="Workspace tools" tint={base} spacing={12} liftable>
      <GlassButton className="iconbtn" aria-expanded={expanded} aria-label={label} data-tip={label}
        onClick={()=>setExpanded(value=>!value)}><Icon name="plus"/></GlassButton>
      <div inert={!expanded}>
        <Menu name="sessions" open={menu==='sessions'} side="top" align="end" className="iconbtn"
          aria-label="Workspaces" data-tip="Workspaces (Ctrl+O)"><Icon name="layers"/></Menu>
      </div>
      <div inert={!expanded}>
        <Tool act="export" icon="download" label="Export entire project as .prop" disabled={!canExport}/>
      </div>
      <div inert={!expanded}>
        <Menu name="settings" open={menu==='settings'} side="top" align="end" className="iconbtn"
          aria-label="Settings" data-tip="Settings"><Icon name="settings"/></Menu>
      </div>
    </GlassGroup>;
  }
  function Pager({page,onPage}){
    const {key,number,count}=page;
    const action=next=>onPage?{onClick:()=>onPage(next)}:
      {act:next<number?'page-prev':'page-next',id:key,'data-page':next};
    return <GlassToolbar className="map-tools proof-routes pages" aria-label="Pages" tint={base}>
      <Tool item {...action(number-1)} icon="left" label="Previous page" disabled={number<=0}/>
      <span aria-live="polite" aria-atomic="true">{number+1} / {count}</span>
      <Tool item {...action(number+1)} icon="right" label="Next page" disabled={number>=count-1}/>
    </GlassToolbar>;
  }
  function render(state,{home,menu,headline,canBack,canForward,canExport,filter,goal,multiple,zoom,checks=[],currentId,proofIndex=0,proofCount=0}){
    const {mode,paused,contrast}=state;
    const workspace=headline+' · Switch workspace';
    function settings(){
      return preferences.map(([key,label])=>
        <div className="setting" key={key}>
          <label htmlFor={'pref-'+key}>{label}</label>
          <AmberSwitch id={'pref-'+key} data-id={key} aria-label={label} checked={state[key]}
            onCheckedChange={value=>toggle(key,value)}/>
        </div>);
    }
    function control(node){
      const {slot,id,selected}=node.dataset;
      switch(slot){
        case 'header':return <GlassSurface material="clear" radius={0}/>;
        case 'navigation':return <>
          {!state.left&&<Tool act="left" icon="sidebar" label="Show sidebar (Ctrl+B)"/>}
          <GlassToolbar aria-label="History" className="history-tools" tint={base}>
            <Tool item act="prev" icon="left" label="Back" tip="Back (Alt+Left)" disabled={!canBack}/>
            <Tool item act="next" icon="right" label="Forward" tip="Forward (Alt+Right)" disabled={!canForward}/>
          </GlassToolbar>
          <Menu name="project" open={menu==='project'} className="project" data-tip={workspace} aria-label={workspace}>
            <span>{headline}</span><Icon name="down" size={14}/>
          </Menu>
        </>;
        case 'info':return <Menu name="info" open={menu==='info'} align="end" className="iconbtn"
          aria-label="Workspace details" data-tip="Workspace details (Ctrl+J)"><Icon name="info"/></Menu>;
        case 'brand':return <Tool act="left" icon="sidebar" label="Hide sidebar (Ctrl+B)"/>;
        case 'search':return <Menu name="search" open={menu==='search'} className="navitem" aria-label="Search" radius={15}>
          <Icon name="search" size={17}/><span>Search</span><kbd>Ctrl K</kbd>
        </Menu>;
        case 'foot':return <Footer menu={menu} canExport={canExport}/>;
        case 'tree':return <GlassToolbar className="tree-tools" aria-label="Workspace files" tint={base}>
          <Menu name="filters" open={menu==='filters'} render={<GlassToolbarButton/>}
            aria-label="Filter workspace" data-tip="Filter by work area, agent, type or status"><Icon name="filter"/></Menu>
          <Tool item act="fold" icon="fold" label="Collapse or expand folders"/>
        </GlassToolbar>;
        case 'grouping':return <AmberSegments label="Group workspace" value={state.groupBy} onChange={changeGrouping}>
          <GlassSegmentedItem value="area">Work areas</GlassSegmentedItem>
          <GlassSegmentedItem value="agent">Agents</GlassSegmentedItem>
        </AmberSegments>;
        case 'filter':return filter&&<GlassButton className="filter" data-act="clear" aria-label="Clear filters" tint={base}>
          <span>{filter}</span><Icon name="close" size={13}/>
        </GlassButton>;
        case 'pages':return <Pager page={{key:id,number:Number(node.dataset.number),count:Number(node.dataset.count)}}/>;
        case 'checks':return checks.map(({name,rows,total,pager})=><section key={name}>
          <h3>{name}<small>{total}</small></h3>
          {rows.map(({id,title,kind,status})=>
            <GlassButton key={id} className="goal check-item" data-act="inspect" data-id={id}
              title={title} aria-current={id===currentId||undefined} radius={15} tint={id===currentId?activeTint:base}>
              {kind==='proof'?<span className="forall" aria-hidden="true">∀</span>:
                <Icon name={({objective:'target',statement:'file',definition:'book',program:'code'})[kind]||'text'} size={16}/>}
              <span className="check-title">{title}</span><small>{status}</small>
            </GlassButton>)}
          {pager&&<Pager page={pager}/>}
        </section>);
        case 'goal':return goal&&<GlassButton className="goal" data-act={multiple?'goals':'inspect'} data-id={goal.id}
          aria-label={multiple?'Switch goal':'Show goal'} radius={15} tint={base}>
          <span className="goal-title" title={goal.title||goal.focus||goal.id}>{goal.title||goal.focus||goal.id}</span><Icon name={multiple?'down':'right'} size={14}/>
        </GlassButton>;
        case 'open-goal':return <GlassButton className="detail-action" data-act="choose" data-id={id} tint={base}>
          Open goal <Icon name="right" size={14}/>
        </GlassButton>;
        case 'sort':return <Tool act="reverse" icon="sort" label="Reverse order"/>;
        case 'note':return <Tool act="copy" icon="copy" label="Copy note" id={id}/>;
        case 'code':return <GlassToolbar className="code-tools" aria-label="Source" tint={base}>
          <Tool item act="wrap" icon="wrap" label="Toggle word wrap" aria-pressed={state.wrap}/>
          <Tool item act="copy" icon="copy" label="Copy source" id={id}/>
        </GlassToolbar>;
        case 'map-mode':return <AmberSegments label="Map view" value={state.mapMode??'workspace'} onChange={changeMap}>
          <GlassSegmentedItem value="workspace">Workspace</GlassSegmentedItem>
          <GlassSegmentedItem value="links">Connections</GlassSegmentedItem>
          <GlassSegmentedItem value="proof">Proof</GlassSegmentedItem>
        </AmberSegments>;
        case 'proof-routes':return state.mapMode==='proof'&&proofCount>1&&
          <GlassToolbar className="map-tools proof-routes" aria-label="Proof attempts" tint={base} floating>
            <Tool item act="proof-prev" icon="left" label="Previous proof attempt" disabled={proofIndex<=0}/>
            <span aria-live="polite" aria-atomic="true">{proofIndex+1} / {proofCount}</span>
            <Tool item act="proof-next" icon="right" label="Next proof attempt" disabled={proofIndex>=proofCount-1}/>
          </GlassToolbar>;
        case 'map':return <GlassToolbar className="map-tools" aria-label="Map navigation" tint={base} floating>
          <GlassToolbarButton className="more" data-act="read">Read document <Icon name="right" size={14}/></GlassToolbarButton>
        </GlassToolbar>;
        case 'zoom':return <GlassToolbar className="zoomrow" aria-label="Map zoom" tint={base} floating>
          <Tool item act="out" icon="minus" label="Zoom out"/>
          <GlassToolbarButton className="zoom" data-act="fit" aria-label="Reset zoom" data-tip="Reset zoom">{zoom<.005?'<1':Math.round(zoom*100)}%</GlassToolbarButton>
          <Tool item act="in" icon="plus" label="Zoom in"/>
          <Tool item act="fit" icon="fit" label="Fit map"/>
        </GlassToolbar>;
        case 'sidebar':return <GlassSurface className="lens" as="span" radius={12} bleed={6} tint={base}>
          <GlassHighlight key={selected} target={selected?node:null} radius={12} tint={base}/>
        </GlassSurface>;
        case 'selection':return <GlassSurface className="lens" as="span" radius={12} bleed={6} tint={activeTint}/>;
        case 'back':return <Tool act="back" icon="left" label="Back" className="iconbtn back"/>;
        case 'close':return <Tool act="close" icon="close" label="Close"/>;
        case 'find':return <GlassSearchField className="searchbox" ref={searchInput} label="Search all items"
          placeholder="Search all items" onValueChange={matches} tint={base}/>;
        case 'preferences':return settings();
      }
    }
    // Commit together before the host measures a pane or moves keyboard focus.
    const slots=home?createPortal(<Home {...home} Icon={Icon} Pager={Pager} tint={base} pane={pane} settings={settings()}/>,document.getElementById('home')):
      Array.from(document.querySelectorAll('[data-slot]'),node=>
      createPortal(control(node),node,node.dataset.slot==='pages'?'pages:'+node.dataset.id:node.id||node.dataset.slot));
    flushSync(()=>root.render(
      <GlassScene className="controls" captureRoot={document.body} appearance="dark" backdrop="#1e1e20"
        adaptive={false} specular={!contrast}>
        <SceneTools bridge={bridge}/>
        {!home&&<><AmberSegments label="Workspace view" value={mode==='map'||mode==='document'?mode:null} onChange={changeView}>
          <GlassSegmentedItem value="document">Document</GlassSegmentedItem>
          <GlassSegmentedItem value="map">Map</GlassSegmentedItem>
        </AmberSegments>
        <AmberSwitch checked={!paused} onCheckedChange={follow}
          aria-label="Follow workspace updates" data-tip="Follow workspace updates"/></>}
        {slots}
      </GlassScene>
    ));
  }
  return {render,ready,
    showHint:anchor=>flushSync(()=>bridge.setAnchor?.(anchor)),
    notify:message=>flushSync(()=>bridge.setMessage?.(message))
  };
}
