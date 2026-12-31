export function homeSessions({sessions=[],saved=[]},query='',oldest=false){
  const term=query.trim().toLowerCase();
  return [...sessions.map(row=>({...row,active:true})),...saved]
    .filter(row=>!term||[row.title,row.project,row.agent].some(value=>value?.toLowerCase().includes(term)))
    .sort((a,b)=>(oldest?1:-1)*String(a.updated||'').localeCompare(b.updated||''));
}

// A selector names a project and investigation, even when the bridge is
// following automatically (root === '') or reading from disk between runs.
export function workspaceTransition(previous,frame,selection){
  if(selection.paused||frame.root!==selection.root)return;
  const before=previous?.data,after=frame.data;
  const switched=previous?.selector!==frame.selector||before?.root!==after?.root;
  // Preserve reading position and navigation when a service reconnects,
  // but fetch the selected document again under the new verifier.
  return {switched,refresh:switched||before?.saved!==after?.saved};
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
