// One tab owns the launch at a time. A refresh starts with a fresh monitor,
// without retrying queued archive commands or recycling outstanding reads.
export async function browserHost(){
  if(location.hostname!=='127.0.0.1')return;
  // The private link belongs to this history entry. A reload can reattach
  // even when site storage is disabled, without keeping the key in the URL.
  const token=location.hash.slice(1)||history.state?.viewer;
  if(!token)return;
  if(location.hash)history.replaceState({viewer:token},'',location.pathname);
  const headers={Authorization:'Bearer '+token};
  const queue=[];
  let receive,running=false,closed=false;
  function disconnect(replaced=false){
    closed=true;
    queue.length=0;
    document.getElementById('app').inert=true;
    document.getElementById('home').hidden=true;
    document.addEventListener('keydown',e=>e.stopImmediatePropagation(),true);
    const banner=document.createElement('div');
    banner.className='offline';
    banner.setAttribute('role','alert');
    banner.textContent=replaced?'Viewer opened in another tab. Reload to switch back.':
      'Viewer disconnected. Reload to reconnect or run propolis ui again.';
    document.body.append(banner);
  }
  async function post(path,body){
    const reply=await fetch(path,{method:'POST',headers,body});
    if(!reply.ok)throw Error(reply.status);
    return reply;
  }
  let preferences;
  try{
    const session=await (await post('/attach','')).json();
    headers['X-Propolis-Page']=session.page;
    preferences=session.preferences;
  }catch{
    disconnect();
    return;
  }
  async function pump(){
    running=true;
    try{
      for(;;){
        const [path,body]=queue.shift()||['/events',''];
        const event=await (await post(path,body)).text();
        if(event)receive({data:JSON.parse(event)});
      }
    }catch(error){
      disconnect(error.message==='409');
    }
  }
  return {
    preferences,
    setPreference(name,value){
      if(closed||preferences[name]===value)return;
      preferences[name]=value;
      queue.push(['/preferences',JSON.stringify(preferences)]);
    },
    addEventListener(_,callback){
      receive=callback;
      if(location.pathname==='/ui/home')queueMicrotask(()=>receive({data:{type:'home'}}));
    },
    postMessage(message){
      if(closed)return;
      queue.push(['/events',JSON.stringify(message)]);
      if(!running)pump();
    }
  };
}
