import {drawMap,focusMap,workspaceMap} from './map.js';

// World coordinates are in CSS pixels. Retain the camera across live updates
// and sidebar resizes, including the user's position in a long investigation.
export function mapViewport(onZoom){
  let plane,model,scene,w,h,zoom=1,x=0,y=0,drag,reset=true;
  let frame,percent;
  const observer=new ResizeObserver(()=>layout());
  const clamp=(v,min,max)=>Math.min(max,Math.max(min,v));
  const fitScale=()=>Math.min(1,(w-44)/scene.width,(h-48)/scene.height);
  function position(smooth=false){
    if(!scene||!plane)return;
    x=clamp(x,Math.min(26,w/2-scene.width*zoom),Math.max(w/2,w-26-scene.width*zoom));
    y=clamp(y,Math.min(24,h/2-scene.height*zoom),Math.max(h/2,h-24-scene.height*zoom));
    const layer=plane.querySelector('#layer');
    layer.classList.toggle('glide',smooth);
    layer.style.transform='translate('+x+'px,'+y+'px) scale('+zoom+')';
    if(percent!==Math.round(zoom*100)&&!frame)frame=requestAnimationFrame(()=>{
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
    const left=x+box.x*zoom,top=y+box.y*zoom;
    const right=left+box.width*zoom,bottom=top+box.height*zoom;
    x+=Math.max(0,18-left)-Math.max(0,right+18-w);
    y+=Math.max(0,18-top)-Math.max(0,bottom+18-h);
  }
  function layout(force=false){
    if(!plane||!plane.clientWidth||!plane.clientHeight)return;
    const width=Math.max(120,plane.clientWidth),height=Math.max(120,plane.clientHeight);
    if(!force&&w===width&&h===height)return;
    const {id,items,by,root,links,focus,card}=model;
    const old=scene?.cards.get(id);
    scene=focus?focusMap(id,links,width):workspaceMap(items,root,by,links,width);
    const layer=plane.querySelector('#layer');
    const html=drawMap(scene,id,card);
    if(layer._last!==html){
      const focused=layer.contains(document.activeElement)?document.activeElement.dataset.id:null;
      // Keep the mounted glass surface when a resize reflows the cards
      // without a React render or a zoom change.
      const lens=layer.querySelector('[data-slot=selection]');
      layer.innerHTML=html;
      if(lens)layer.querySelector('[data-slot=selection]')?.replaceWith(lens);
      layer._last=html;
      if(focused)layer.querySelector('[data-id="'+CSS.escape(focused)+'"]')?.focus({preventScroll:true});
    }
    const current=scene.cards.get(id);
    if(reset){
      // Open at readable scale. Fit is an explicit way to see the entire canvas.
      zoom=Math.min(1,Math.max(.78,(width-48)/scene.width));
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
    position();
  }
  function highlight(id){
    const neighbors=model.near.get(id);
    plane.classList.toggle('tracing',!!neighbors?.size);
    for(const path of plane.querySelectorAll('.wire')){
      path.classList.toggle('traced',path.dataset.from===id||path.dataset.to===id);
    }
    for(const node of plane.querySelectorAll('.node')){
      node.classList.toggle('traced',id===node.dataset.id||!!neighbors?.has(node.dataset.id));
    }
  }
  function bind(){
    plane.onpointerdown=e=>{
      if(e.button!==0||e.target.closest('button'))return;
      plane.setPointerCapture(e.pointerId);
      drag={x:e.clientX-x,y:e.clientY-y};
    };
    plane.onpointermove=e=>{
      if(!drag)return;
      x=e.clientX-drag.x;
      y=e.clientY-drag.y;
      position();
    };
    plane.onlostpointercapture=()=>{drag=null};
    plane.addEventListener('wheel',e=>{
      e.preventDefault();
      if(e.ctrlKey||e.metaKey){
        const r=plane.getBoundingClientRect();
        scale(Math.exp(-e.deltaY*.003),e.clientX-r.x,e.clientY-r.y);
      }else{
        x-=e.deltaX;
        y-=e.deltaY;
        position();
      }
    },{passive:false});
    plane.onkeydown=e=>{
      if(e.ctrlKey||e.metaKey||e.altKey)return;
      if(e.key==='+'||e.key==='=')scale(1.2);
      else if(e.key==='-')scale(1/1.2);
      else if(e.key==='0')fit();
      else if(e.key.startsWith('Arrow')){
        x+=e.key==='ArrowRight'?-48:e.key==='ArrowLeft'?48:0;
        y+=e.key==='ArrowDown'?-48:e.key==='ArrowUp'?48:0;
        position();
      }else return;
      e.preventDefault();
      e.stopPropagation();
    };
    for(const type of ['focusin','focusout','pointerover','pointerout']){
      plane.addEventListener(type,e=>{
        const node=e.target.closest('.node');
        if(!node||node.contains(e.relatedTarget))return;
        if(type==='focusin'&&node.matches(':focus-visible')){
          reveal(node.dataset.id);
          position();
        }
        highlight(type==='focusin'||type==='pointerover'?node.dataset.id:null);
      });
    }
  }
  function disconnect(){
    observer.disconnect();
    plane=model=scene=drag=null;
    reset=true;
    zoom=1;
  }
  return {
    get zoom(){return zoom},
    disconnect,scale,fit,
    show(element,next){
      if(plane!==element){
        disconnect();
        plane=element;
        bind();
        observer.observe(plane);
      }
      if(!model||model.focus!==next.focus||model.by!==next.by||
        model.filter!==next.filter||next.focus&&model.id!==next.id)reset=true;
      next.reveal=reset||next.id!==model?.id;
      model=next;
      plane.classList.remove('tracing');
      layout(true);
    }
  };
}
