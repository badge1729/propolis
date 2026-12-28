import {createPressMachine,solveSpring} from '@moerat/liquid-glass';

const reduced=()=>matchMedia('(prefers-reduced-motion: reduce)').matches;

// Sample Moerat's tap once. Limit expansion to the sidebar gutters,
// and keep each row's text and hit area stationary.
const tap=createPressMachine({scale:1.035});
tap.size(220,32);
tap.press();
tap.release();
const selectionFrames=[];
for(let i=0;i<90;i++){
  const {scale,moving}=tap.advance(1/120);
  selectionFrames.push({scale,opacity:Math.min(1,.25+i/10)});
  if(!moving)break;
}
export function followSelection(marker){
  const root=marker.parentElement;
  let target,key,animation;
  function place(){
    const visible=target?.isConnected&&!target.closest('.collapsed');
    const next=visible?(target.dataset.id||target.dataset.act):null;
    if(visible){
      const bounds=target.getBoundingClientRect();
      marker.style.top=(bounds.top-root.getBoundingClientRect().top)+'px';
      marker.style.height=bounds.height+'px';
    }
    if(next===key)return;
    key=next;
    marker.dataset.selected=key??'';
    animation?.cancel();
    marker.style.opacity=visible?'1':'0';
    if(visible&&!reduced())animation=marker.animate(selectionFrames,{duration:selectionFrames.length*1000/120});
  }
  const observer=new ResizeObserver(place);
  observer.observe(root);
  return row=>{
    if(target!==row){
      if(target)observer.unobserve(target);
      target=row;
      if(row)observer.observe(row);
    }
    place();
  };
}

// Expand glass from the control that opened it. A tall pane needs far less
// stretch than a compact popover to keep its text readable during travel.
export function transitionPane(element,trigger,opening){
  if(reduced())return;
  const floating=element.classList.contains('floating');
  const right=element.classList.contains('side-right');
  const inset=right?1:-1;
  if(!floating&&opening){
    const pane=element.getBoundingClientRect();
    const from=trigger?.isConnected&&trigger.getBoundingClientRect();
    const y=from?Math.max(0,Math.min(pane.height,from.top+from.height/2-pane.top)):0;
    element.style.transformOrigin=(right?'right ':'left ')+y+'px';
  }
  const pose=k=>({
    opacity:Math.min(1,Math.max(0,1-k*1.15)),
    transform:floating
      ?`translateY(${-9*k}px) scale(${1-.18*k},${1-.34*k})`
      :`translateX(${inset*12*k}px) scale(${1-.075*k},${1-.035*k})`
  });
  if(!opening){
    const {opacity,transform}=getComputedStyle(element);
    return element.animate([{opacity,transform},pose(1)],{duration:155,easing:'cubic-bezier(.3,0,.32,1)'});
  }
  const spring=floating?{response:.32,dampingRatio:.78}:{response:.36,dampingRatio:.85};
  const frames=Array.from({length:25},(_,i)=>{
    const t=i/24;
    return pose(i===24?0:solveSpring(spring,1,0,t*spring.response).offset);
  });
  return element.animate(frames,{duration:spring.response*1000});
}
