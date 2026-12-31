// The launch secret stays out of HTTP URLs and survives a tab refresh.
export function browserHost(){
  if(location.hostname!=='127.0.0.1')return;
  const token=location.hash.slice(1)||sessionStorage.getItem('viewer');
  if(!token)return;
  sessionStorage.setItem('viewer',token);
  history.replaceState(null,'',location.pathname);
  const queue=[];
  let receive,running=false;
  async function pump(){
    running=true;
    try{
      for(;;){
        const reply=await fetch('/events',{method:'POST',headers:{Authorization:'Bearer '+token},
          body:queue.shift()||''});
        if(!reply.ok)throw Error(reply.status);
        for(const line of (await reply.text()).split('\n')){
          if(line)receive({data:JSON.parse(line)});
        }
      }
    }catch{
      const banner=document.createElement('div');
      banner.className='offline';
      banner.setAttribute('role','alert');
      banner.textContent='Viewer disconnected. Run propolis ui to reconnect.';
      document.body.append(banner);
    }
  }
  return {
    addEventListener(_,callback){
      receive=callback;
      if(location.pathname==='/ui/home')queueMicrotask(()=>receive({data:{type:'home'}}));
    },
    postMessage(message){
      queue.push(JSON.stringify(message));
      if(!running)pump();
    }
  };
}
