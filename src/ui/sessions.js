import {pageAt} from './organization.js';

const byDate=(a,b)=>String(a.updated||'').localeCompare(b.updated||'');
export function homeSessions({sessions=[],saved=[]}){
  return [...sessions.map(row=>({...row,active:true})),...saved].sort((a,b)=>byDate(b,a));
}

// Search the entire catalog, then mount only one page of glass controls.
export function sessionPage(all,query='',oldest=false,number=0){
  const term=query.trim().toLowerCase();
  const rows=term?all.filter(row=>[row.title,row.project,row.agent].some(value=>value?.toLowerCase().includes(term))):all;
  return pageAt(oldest?[...rows].sort(byDate):rows,'home',number);
}

// A selector names a project and investigation, even when the bridge is
// following automatically (root === '') or reading from disk between runs.
export function workspaceTransition(previous,frame,selection){
  if(selection.paused||frame.root!==selection.root)return;
  const before=previous?.data,after=frame.data;
  // A missing snapshot is a gap in this investigation, not a new one.
  // Drop the old evidence but keep navigation until its selector changes.
  const switched=!previous||(previous.selector??previous.root)!==(frame.selector??frame.root)||
    (!!before&&!!after&&before.root!==after.root);
  return {switched,refresh:switched||!!before!==!!after||before?.saved!==after?.saved};
}

export function workspaceSections({sessions=[],saved=[]}){
  return [['Active sessions',sessions],['Saved workspaces',saved]].filter(([,rows])=>rows.length);
}

// A delta belongs to one exact live frame, including its verifier epoch.
// Revision insertion order puts the edited document last.
export function mergeDocument(previous,frame){
  const base=previous?.data,change=frame.data;
  if(previous?.selector!==frame.selector||base?.saved!==false||base.root!==change.root||
    !change.baseGuard||base.pageGuard!==change.baseGuard||base.events.at(-1)?.seq!==change.since)return;
  const records=base.records.filter(row=>row.id!==change.document.id);
  records.push(change.document);
  const updated=records.reduce((latest,row)=>row.updated>latest?row.updated:latest,'');
  return {...base,records,updated,events:change.events,pageGuard:change.pageGuard};
}
