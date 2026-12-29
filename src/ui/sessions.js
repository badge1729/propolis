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
