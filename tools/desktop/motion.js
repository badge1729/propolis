import {createPressMachine} from '@moerat/liquid-glass';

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
