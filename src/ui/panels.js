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
const sides=['left','right'];
const minimum={left:190,right:246};
const clamp=(v,min,max)=>Math.min(max,Math.max(min,v));

export function panelSizes(width,visible,preferred,priority){
  const compact=width<=1020,small=width<=1200;
  const defaults={
    left:compact?190:small?211:clamp(Math.round(width*.18),228,292),
    right:compact?246:small?290:clamp(Math.round(width*.24),316,390)
  };
  const size={};
  for(const side of sides){
    const wanted=preferred[side]||defaults[side];
    size[side]=clamp(wanted,minimum[side],Math.max(minimum[side],Math.floor(width*.42)));
  }
  // Keep the toolbar and text usable with both panels open.
  const available=Math.max(minimum.left+minimum.right,width-440);
  if(visible.left&&visible.right&&size.left+size.right>available){
    const extra=available-minimum.left-minimum.right;
    const leftShare=(size.left-minimum.left)/(size.left+size.right-minimum.left-minimum.right);
    // During a drag, use the requested pixel width even if both stored
    // widths came from a much larger window.
    size.left=priority==='left'?Math.min(size.left,available-minimum.right):
      priority==='right'?Math.max(minimum.left,available-size.right):
      minimum.left+Math.round(extra*leftShare);
    size.right=available-size.left;
  }
  const max={};
  for(const side of sides){
    const other=side==='left'?'right':'left';
    max[side]=Math.min(Math.floor(width*.42),available-(visible[other]?size[other]:0));
  }
  return {size,max};
}

export function setupPanels(app,state,get,set){
  const preferred={},handles={};
  let drag,priority;
  function apply(){
    const {size,max}=panelSizes(app.clientWidth,state,preferred,priority);
    for(const side of sides){
      const handle=handles[side];
      app.style.setProperty('--'+side,size[side]+'px');
      handle.hidden=!state[side];
      handle.setAttribute('aria-valuenow',size[side]);
      handle.setAttribute('aria-valuemax',max[side]);
    }
  }
  function change(side,value){
    const max=Number(handles[side].getAttribute('aria-valuemax'));
    priority=value===null?undefined:side;
    preferred[side]=value===null?0:clamp(Math.round(value),minimum[side],max);
    apply();
  }
  const persist=side=>set(side+'-width',String(preferred[side]));
  for(const side of sides){
    const handle=handles[side]=app.querySelector('[data-divider='+side+']');
    const direction=side==='left'?1:-1;
    preferred[side]=Number(get(side+'-width'))||0;
    handle.setAttribute('aria-valuemin',minimum[side]);
    handle.addEventListener('pointerdown',e=>{
      if(drag||e.button!==0||!e.isPrimary)return;
      handle.setPointerCapture(e.pointerId);
      drag={pointer:e.pointerId,x:e.clientX,width:Number(handle.getAttribute('aria-valuenow'))};
      app.classList.add('resizing');
    });
    handle.addEventListener('pointermove',e=>{
      if(e.pointerId===drag?.pointer)change(side,drag.width+direction*(e.clientX-drag.x));
    });
    handle.addEventListener('lostpointercapture',e=>{
      if(e.pointerId!==drag?.pointer)return;
      drag=null;
      app.classList.remove('resizing');
      persist(side);
    });
    handle.addEventListener('dblclick',()=>{change(side,null);persist(side)});
    handle.addEventListener('keydown',e=>{
      if(e.altKey||e.metaKey||e.ctrlKey)return;
      if(!['ArrowLeft','ArrowRight','Home','End','Enter'].includes(e.key))return;
      e.preventDefault();
      const current=Number(handle.getAttribute('aria-valuenow'));
      const step=direction*(e.shiftKey?32:8)*(e.key==='ArrowRight'?1:-1);
      change(side,e.key==='Enter'?null:e.key==='Home'?minimum[side]:e.key==='End'?Infinity:current+step);
      persist(side);
    });
  }
  window.addEventListener('resize',()=>{priority=undefined;apply()});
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
