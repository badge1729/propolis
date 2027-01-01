import {memo,useMemo,useRef,useState} from 'react';
import {GlassButton,GlassMenu,GlassMenuTrigger,GlassMenuPopup,GlassSearchField,GlassSurface} from '@moerat/liquid-glass/react';
import {sessionPage} from '../../src/ui/sessions.js';

function updated(at){
  if(!at||isNaN(Date.parse(at)))return '—';
  const date=new Date(at);
  return date.toDateString()===new Date().toDateString()
    ?date.toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'})
    :date.toLocaleDateString([],{day:'numeric',month:'short',year:'numeric'});
}

// Moerat normally dismisses a command menu on Tab. Let users move through
// the settings first, then leave the panel at either end.
function navigateSettings(event){
  const {key,shiftKey,currentTarget}=event;
  if(!['Tab','ArrowDown','ArrowUp'].includes(key))return;
  const buttons=[...currentTarget.querySelectorAll('button:enabled')];
  const index=buttons.indexOf(document.activeElement);
  const back=key==='ArrowUp'||(key==='Tab'&&shiftKey);
  const next=index<0?(back?buttons.length-1:0):index+(back?-1:1);
  if(key==='Tab'&&!buttons[next])return;
  event.preventDefault();
  event.stopPropagation();
  buttons.at(next%buttons.length)?.focus();
}

// The featured map updates independently of the table. Pass scalar fields
// so unchanged rows stay mounted even when a new catalog arrives.
const Session=memo(function Session({selector,project,title,agent,active,files,updated:at,open,archive,transferring,Icon,tint}){
  return <tr>
    <td><button className="session-open" onClick={()=>open(selector)}><Icon name="folder" size={19}/>
      <span>{title||project}<small>{[title&&project,agent].filter(Boolean).join(' · ')}</small></span></button></td>
    <td><span className={active?'session-status active':'session-status'}>{active?'Active':'Saved'}</span></td>
    <td>{files}</td><td>{updated(at)}</td>
    <td><GlassButton className="home-action" tint={tint} disabled={transferring} data-tip={'Export entire project · '+project}
      aria-label={'Export entire project '+project+' as .prop'} onClick={()=>archive('export',selector)}>
      <Icon name="download" size={15}/>.prop
    </GlassButton></td>
  </tr>;
});

export function Home({catalog,all,featured,recent,preview,archive,open,transfer,transferring,Icon,Pager,tint,pane,settings}){
  const [query,search]=useState('');
  const [settingsOpen,setSettingsOpen]=useState(false);
  const settingsButton=useRef(null);
  function closeSettings(){
    setSettingsOpen(false);
    settingsButton.current?.focus({preventScroll:true});
  }
  const [oldest,sort]=useState(false);
  const [number,go]=useState(0);
  const {rows,total,pager}=useMemo(()=>sessionPage(all,query,oldest,number),[all,query,oldest,number]);
  return <>
    <GlassSurface className="home-bar" material="clear" radius={0}>
      <div className="brand"><img src="mark.svg" width="23" height="29" alt=""/>Propolis</div>
      <GlassButton className="home-action" tint={tint} disabled={transferring} onClick={()=>archive('import')}>
        <Icon name="folder"/> Import .prop
      </GlassButton>
      <GlassMenu open={settingsOpen} onOpenChange={setSettingsOpen}>
        <GlassMenuTrigger ref={settingsButton} className="iconbtn" tint={tint} aria-label="Settings" data-tip="Settings">
          <Icon name="settings"/>
        </GlassMenuTrigger>
        <GlassMenuPopup container={document.getElementById('home')} className="workspace-menu home-settings"
          tint={pane} radius={22} align="end" aria-labelledby="home-settings-title" onKeyDownCapture={navigateSettings}>
          <div className="bar">
            <h2 id="home-settings-title">View settings</h2>
            <GlassButton className="iconbtn" tint={tint} aria-label="Close settings" onClick={closeSettings}>
              <Icon name="close"/>
            </GlassButton>
          </div>
          <div className="preferences">{settings}</div>
        </GlassMenuPopup>
      </GlassMenu>
    </GlassSurface>
    <div className="home-scroll"><div className="library">
      {featured&&<GlassSurface as="section" className="home-feature" material="clear" radius={24} smoothing={1}>
        {preview&&<div className="home-map" inert aria-hidden="true" ref={preview}>
          <div className="map-layer"/>
        </div>}
        <div className="home-meta"><Icon name="history" size={15}/>{recent?'Last opened':'Recently updated'} · {featured.project}</div>
        <h1>{featured.title||featured.project}</h1>
        <p>{[featured.agent,featured.files+' files','Updated '+updated(featured.updated)].filter(Boolean).join(' · ')}</p>
        <GlassButton className="home-action" tint={tint} onClick={()=>open(featured.selector)}>
          {recent?'Resume session':'Open session'} <Icon name="right" size={16}/>
        </GlassButton>
      </GlassSurface>}
      <div className="home-heading">
        <h2>Sessions</h2><span className="quiet">{total}</span>
        {pager&&<Pager page={pager} onPage={go}/>}
        <GlassSearchField className="searchbox" tint={tint} label="Find a session" placeholder="Find a session"
          onValueChange={value=>{go(0);search(value)}}/>
      </div>
      {transfer&&<p className="transfer" role="status">{transfer}</p>}
      {rows.length?<table className="sessions" aria-label="Sessions">
        <thead><tr>
          <th>Problem</th><th>Status</th><th>Files</th>
          <th aria-sort={oldest?'ascending':'descending'}><button onClick={()=>{go(0);sort(!oldest)}}>Updated {oldest?'↑':'↓'}</button></th>
          <th>Export</th>
        </tr></thead>
        <tbody>{rows.map(row=><Session key={row.selector} {...row}
          open={open} archive={archive} transferring={transferring} Icon={Icon} tint={tint}/>)}</tbody>
      </table>:<p className="home-empty">{!catalog.sessions?'Finding sessions…':all.length?'No matching sessions.':
        'Open a project with Propolis or import a .prop archive. New sessions appear here automatically.'}</p>}
      {rows.length>0&&<p className="quiet">Each .prop export includes all investigations and eligible source files in the project.</p>}
    </div></div>
  </>;
}
