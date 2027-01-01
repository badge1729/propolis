import {drawMap,focusMap,mapWindow,proofMap,workspaceMap} from './map.js';

// World coordinates are in CSS pixels. Retain the camera across live updates
// and sidebar resizes, including the user's position in a long investigation.
export function mapViewport(onZoom){
  let plane,model,scene,w,h,zoom=1,x=0,y=0,drag,reset=true;
  let frame,percent,coverage,listeners,restoring=false;
  const observer=new ResizeObserver(()=>layout());
  const clamp=(v,min,max)=>Math.min(max,Math.max(min,v));
  const fitScale=()=>Math.min(1,(w-44)/scene.width,(h-48)/scene.height);
  function position(smooth=false,force=false){
    if(!scene||!plane)return;
    x=clamp(x,Math.min(26,w/2-scene.width*zoom),Math.max(w/2,w-26-scene.width*zoom));
    y=clamp(y,Math.min(24,h/2-scene.height*zoom),Math.max(h/2,h-24-scene.height*zoom));
    const layer=plane.querySelector('.map-layer');
    layer.classList.toggle('glide',smooth);
    layer.style.transform='translate('+x+'px,'+y+'px) scale('+zoom+')';
    if(!plane.inert){
      // Skip alternate grid lines at overview scales to keep them at least 24px apart.
      let step=48*zoom;
      while(step<24)step*=2;
      plane.style.backgroundSize=step+'px '+step+'px';
      plane.style.backgroundPosition=x+'px '+y+'px';
    }
    const next=mapWindow(scene,x,y,w,h,zoom,coverage);
    if(force||coverage!==next){
      coverage=next;
      paint(layer);
    }
    if(onZoom&&percent!==Math.round(zoom*100)&&!frame)frame=requestAnimationFrame(()=>{
      frame=null;
      if(!plane)return;
      percent=Math.round(zoom*100);
      onZoom();
    });
  }
  function fit(){
    if(!scene)return;
    zoom=fitScale();
    x=(w-scene.width*zoom)/2;
    y=(h-scene.height*zoom)/2;
    position(true);
  }
  function scale(factor,u=w/2,v=h/2){
    if(!scene)return;
    const next=clamp(zoom*factor,Math.min(.25,fitScale()),2.5);
    x=u+(x-u)*next/zoom;
    y=v+(y-v)*next/zoom;
    zoom=next;
    position();
  }
  function reveal(id){
    const box=scene?.cards.get(id);
    if(!box)return;
    if(coverage?.overview)zoom=1;
    const left=x+box.x*zoom,top=y+box.y*zoom;
    const right=left+box.width*zoom,bottom=top+box.height*zoom;
    x+=Math.max(0,18-left)-Math.max(0,right+18-w);
    y+=Math.max(0,18-top)-Math.max(0,bottom+18-h);
  }
  function paint(layer){
    const focused=layer.contains(document.activeElement)?document.activeElement.dataset.id:null;
    const html=drawMap(scene,model.id,model.card,coverage,focused);
    if(layer._last!==html){
      // Keep the mounted glass surface when a resize reflows the cards
      // without a React render or a zoom change.
      const lens=layer.querySelector('[data-slot=selection]');
      layer.innerHTML=html;
      if(lens)layer.querySelector('[data-slot=selection]')?.replaceWith(lens);
      layer._last=html;
      if(focused){
        restoring=true;
        layer.querySelector('[data-id="'+CSS.escape(focused)+'"]')?.focus({preventScroll:true});
        restoring=false;
      }
      highlight(layer.querySelector('.node:focus-visible,.node:hover')?.dataset.id);
    }
  }
  function layout(force=false){
    if(!plane||!plane.clientWidth||!plane.clientHeight){
      if(force)scene=null; // A snapshot may arrive while the view is hidden.
      return;
    }
    const width=Math.max(120,plane.clientWidth),height=Math.max(120,plane.clientHeight);
    if(!force&&scene&&w===width&&h===height)return;
    const {id,groups,links,focus,nodes}=model;
    const old=scene?.cards.get(id);
    // Heights affect the camera and visible window, never card geometry.
    const reflow=force||!scene||w!==width;
    if(reflow){
      const layoutWidth=plane.inert?Math.max(740,width*2.3):width;
      scene=nodes?proofMap(nodes,links,width):focus?focusMap(id,links,width):workspaceMap(groups,links,layoutWidth);
    }
    if(plane.inert){
      // Keep the objective and upper branches legible even on very tall maps.
      w=width;h=height;
      zoom=Math.min(.65,(w-24)/scene.width,Math.max(.38,(h-22)/scene.height));
      x=(w-scene.width*zoom)/2;
      y=Math.max(10,(h-scene.height*zoom)/2);
      return position(false,reflow);
    }
    const current=scene.cards.get(id);
    if(reset){
      // Open at readable scale. Fit is an explicit way to see the entire canvas.
      zoom=nodes?Math.max(.72,Math.min(1,(width-44)/scene.width,(height-48)/scene.height)):
        Math.min(1,Math.max(.78,(width-48)/scene.width));
      x=(width-scene.width*zoom)/2;
      y=Math.max(22,(height-scene.height*zoom)/2);
      if(focus&&current&&!current.objective)y=height/2-(current.y+current.height/2)*zoom;
      reset=false;
    }else{
      x+=(width-w)/2;
      y+=(height-h)/2;
      if(old&&current){
        x+=(old.x-current.x)*zoom;
        y+=(old.y-current.y)*zoom;
      }
    }
    w=width;h=height;
    if(model.reveal){
      reveal(id);
      model.reveal=false;
    }
    position(false,reflow);
  }
  function highlight(id){
    // Trace only visible edges. A filtered-out neighbor cannot be highlighted.
    const neighbors=new Set();
    for(const edge of plane.querySelectorAll('.wire')){
      const {from,to}=edge.dataset;
      const linked=from===id||to===id;
      edge.classList.toggle('traced',linked);
      edge.classList.toggle('outgoing',from===id);
      if(linked)neighbors.add(from===id?to:from);
    }
    plane.classList.toggle('tracing',neighbors.size>0);
    for(const node of plane.querySelectorAll('.node')){
      node.classList.toggle('traced',id===node.dataset.id||neighbors.has(node.dataset.id));
    }
  }
  function bind(){
    // Home can detach and reuse this same plane. Release every gesture
    // together so the next visit cannot apply a wheel or key event twice.
    listeners=new AbortController();
    const on=(type,handler)=>plane.addEventListener(type,handler,{signal:listeners.signal,passive:false});
    on('pointerup',e=>{
      if(!coverage?.overview||!drag||Math.hypot(e.clientX-drag.startX,e.clientY-drag.startY)>4)return;
      const r=plane.getBoundingClientRect();
      scale(1/zoom,e.clientX-r.x,e.clientY-r.y);
    });
    on('pointerdown',e=>{
      if(e.button!==0||e.target.closest('button'))return;
      plane.setPointerCapture(e.pointerId);
      drag={x:e.clientX-x,y:e.clientY-y,startX:e.clientX,startY:e.clientY};
    });
    on('pointermove',e=>{
      if(!drag)return;
      x=e.clientX-drag.x;
      y=e.clientY-drag.y;
      position();
    });
    on('lostpointercapture',()=>{drag=null});
    on('wheel',e=>{
      e.preventDefault();
      if(e.ctrlKey||e.metaKey){
        const r=plane.getBoundingClientRect();
        scale(Math.exp(-e.deltaY*.003),e.clientX-r.x,e.clientY-r.y);
      }else{
        x-=e.deltaX;
        y-=e.deltaY;
        position();
      }
    });
    on('keydown',e=>{
      if(e.ctrlKey||e.metaKey||e.altKey)return;
      if(e.key==='Tab'&&coverage&&e.target.dataset.id){
        const ids=[...scene.cards.keys()];
        const id=ids[ids.indexOf(e.target.dataset.id)+(e.shiftKey?-1:1)];
        if(!id)return;
        const selector='[data-id="'+CSS.escape(id)+'"]';
        if(!coverage.overview&&plane.querySelector(selector))return;
        reveal(id);
        position();
        plane.querySelector(selector)?.focus({preventScroll:true});
      }else if(e.key==='+'||e.key==='=')scale(1.2);
      else if(e.key==='-')scale(1/1.2);
      else if(e.key==='0')fit();
      else if(e.key.startsWith('Arrow')){
        x+=e.key==='ArrowRight'?-48:e.key==='ArrowLeft'?48:0;
        y+=e.key==='ArrowDown'?-48:e.key==='ArrowUp'?48:0;
        position();
      }else return;
      e.preventDefault();
      e.stopPropagation();
    });
    for(const type of ['focusin','focusout','pointerover','pointerout']){
      on(type,e=>{
        const node=e.target.closest('.node');
        if(!node||node.contains(e.relatedTarget))return;
        if(type==='focusin'&&!restoring&&node.matches(':focus-visible')){
          reveal(node.dataset.id);
          position();
        }
        const next=type==='focusin'||type==='pointerover'?node:
          plane.querySelector(type==='pointerout'?'.node:focus-visible':'.node:hover');
        highlight(next?.dataset.id);
      });
    }
  }
  function disconnect(){
    observer.disconnect();
    listeners?.abort();
    plane=model=scene=drag=listeners=null;
    coverage=undefined;
    reset=true;
    zoom=1;
  }
  return {
    get zoom(){return zoom},
    disconnect,scale,fit,
    press(){
      const card=plane?.querySelector('.node[aria-pressed=true]');
      if(!card||plane.inert||matchMedia('(prefers-reduced-motion: reduce)').matches)return;
      const active=card.getAnimations().find(a=>a.id==='map-press');
      const start=active?getComputedStyle(card).transform:'scale(1)';
      active?.cancel();
      card.animate([
        {transform:start,easing:'ease-out'},
        {transform:'scale(.975)',offset:.25,easing:'ease-in-out'},
        {transform:'scale(1.008)',offset:.68,easing:'ease-in-out'},
        {transform:'scale(1)'}
      ],{id:'map-press',duration:320});
    },
    show(element,next){
      if(plane!==element){
        disconnect();
        plane=element;
        if(!plane.inert)bind();
        observer.observe(plane);
      }
      // Search replies and sidebar paging can repaint the UI without
      // changing the graph. Keep the mounted scene and check only its size.
      const sameScene=model&&!reset&&model.focus===next.focus&&
        model.by===next.by&&model.filter===next.filter&&next.nodes===model.nodes&&
        next.groups===model.groups&&next.links===model.links;
      if(sameScene&&model.id===next.id)return layout();
      if(sameScene&&!next.focus&&!coverage?.overview){
        const layer=plane.querySelector('.map-layer');
        const old=layer.querySelector('.node[aria-pressed=true]');
        const card=layer.querySelector('.node[data-id="'+CSS.escape(next.id)+'"]');
        if(old&&card){
          model=next;
          old.setAttribute('aria-pressed','false');
          card.setAttribute('aria-pressed','true');
          card.prepend(old.querySelector('[data-slot=selection]'));
          for(const wire of layer.querySelectorAll('.wire:not(.stale)')){
            const active=wire.dataset.from===next.id||wire.dataset.to===next.id;
            wire.classList.toggle('active',active);
            wire.classList.toggle('ordinary',!active);
          }
          layer._last=undefined;
          reveal(next.id);
          return position();
        }
      }
      if(!model||model.focus!==next.focus||model.by!==next.by||
        model.filter!==next.filter||next.focus&&model.id!==next.id)reset=true;
      next.reveal=reset||next.id!==model?.id;
      model=next;
      layout(true);
    }
  };
}
