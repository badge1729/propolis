// Mount only the branches being opened and let the existing grid transition
// finish before retiring a branch. Reversing a click reuses its live rows.
export async function transitionFolders(root,ids,open,content){
  const branches=[];
  for(const button of root.querySelectorAll('.folder')){
    if(!ids.has(button.dataset.id)||button.getAttribute('aria-expanded')===String(open))continue;
    const group=button.parentElement;
    if(open&&!button.nextElementSibling)group.insertAdjacentHTML('beforeend',content(button.dataset.id));
    branches.push(button.nextElementSibling);
  }
  // Establish the starting track size once for every newly inserted branch.
  if(open&&branches.length)root.getBoundingClientRect();
  for(const branch of branches){
    branch.inert=!open;
    branch.parentElement.classList.toggle('collapsed',!open);
  }
  if(open)return;
  const animations=branches.flatMap(branch=>branch.getAnimations());
  await Promise.allSettled(animations.map(a=>a.finished));
  for(const branch of branches)if(branch.inert)branch.remove();
}

// Preferred widths survive smaller windows. Only an explicit resize updates them.
const clamp=(v,min,max)=>Math.min(max,Math.max(min,v));

export function setupSidebar(app,state,get,set){
  const handle=app.querySelector('.divider');
  let drag,preferred=Number(get('left-width'))||0;
  function apply(){
    const width=app.clientWidth;
    const max=Math.max(190,Math.min(Math.floor(width*.42),width-440));
    const fallback=width<=1020?190:width<=1200?211:clamp(Math.round(width*.18),228,292);
    const size=clamp(preferred||fallback,190,max);
    app.style.setProperty('--left',size+'px');
    handle.hidden=!state.left;
    handle.setAttribute('aria-valuenow',size);
    handle.setAttribute('aria-valuemin',190);
    handle.setAttribute('aria-valuemax',max);
  }
  const current=()=>Number(handle.getAttribute('aria-valuenow'));
  function change(value){
    preferred=value===null?0:clamp(value,190,Number(handle.getAttribute('aria-valuemax')));
    apply();
  }
  function persist(){set('left-width',String(preferred))}
  handle.addEventListener('pointerdown',e=>{
    if(drag||e.button!==0||!e.isPrimary)return;
    handle.setPointerCapture(e.pointerId);
    drag={pointer:e.pointerId,x:e.clientX,width:current()};
    app.classList.add('resizing');
  });
  handle.addEventListener('pointermove',e=>{
    if(e.pointerId===drag?.pointer)change(drag.width+e.clientX-drag.x);
  });
  handle.addEventListener('lostpointercapture',e=>{
    if(e.pointerId!==drag?.pointer)return;
    drag=null;
    app.classList.remove('resizing');
    persist();
  });
  handle.addEventListener('dblclick',()=>{change(null);persist()});
  handle.addEventListener('keydown',e=>{
    if(e.altKey||e.metaKey||e.ctrlKey)return;
    if(!['ArrowLeft','ArrowRight','Home','End','Enter'].includes(e.key))return;
    e.preventDefault();
    const step=(e.shiftKey?32:8)*(e.key==='ArrowRight'?1:-1);
    change(e.key==='Enter'?null:e.key==='Home'?190:e.key==='End'?Infinity:current()+step);
    persist();
  });
  window.addEventListener('resize',apply);
  apply();
  return apply;
}

// One tooltip per window. Keep it outside clipped panes and reuse the same
// Moerat surface for pointer and keyboard access.
export function setupHints(hint,showHint){
  let timer,anchor;
  function hide(){
    clearTimeout(timer);
    anchor=null;
    if(hint.hidden)return;
    hint.hidden=true;
    showHint(null);
  }
  function schedule(node,delay){
    if(!node||anchor===node)return;
    hide();
    anchor=node;
    timer=setTimeout(()=>{
      if(!node.isConnected||node.closest('[inert]')||!node.getClientRects().length)return hide();
      const r=node.getBoundingClientRect();
      hint.hidden=false;
      showHint(node);
      const left=clamp(r.left+(r.width-hint.offsetWidth)/2,8,innerWidth-hint.offsetWidth-8);
      const above=r.top-hint.offsetHeight-9;
      hint.style.left=left+'px';
      hint.style.top=clamp(above>=8?above:r.bottom+9,8,innerHeight-hint.offsetHeight-8)+'px';
    },delay);
  }
  const target=e=>e.target.closest?.('[data-tip]');
  document.addEventListener('pointerover',e=>{if(e.pointerType!=='touch')schedule(target(e),420)});
  document.addEventListener('focusin',e=>{if(e.target.matches(':focus-visible'))schedule(target(e),240)});
  for(const type of ['pointerout','focusout'])document.addEventListener(type,e=>{
    if(anchor===target(e)&&!anchor?.contains(e.relatedTarget))hide();
  });
  for(const type of ['pointerdown','keydown','scroll'])document.addEventListener(type,hide,true);
  window.addEventListener('blur',hide);
  window.addEventListener('resize',hide);
  return hide;
}
