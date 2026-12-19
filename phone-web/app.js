'use strict';
const byId=id=>document.getElementById(id);
const hide=(id,value=true)=>{byId(id).hidden=value;};
const text=(id,value)=>{byId(id).textContent=value;};
const node=(tag,cls,txt)=>{
  const el=document.createElement(tag);
  if(cls)el.className=cls;
  if(txt!=null)el.textContent=txt;
  return el;
};
const svg=name=>{
  const ns='http://www.w3.org/2000/svg';
  const icon=document.createElementNS(ns,'svg');
  const use=document.createElementNS(ns,'use');
  use.setAttribute('href','#'+name);icon.append(use);
  icon.setAttribute('aria-hidden','true');
  return icon;
};
const fmt=n=>{
  let i=0;
  while(n>=999.5&&i<4){n/=1000;i++;}
  return n.toFixed(!i||n>=100?0:1)+' '+['B','KB','MB','GB','TB'][i];
};
function type(name){return /\.(png|webp|jpg|jpeg|heic|gif|avif|bmp)$/i.test(name)?'image':'file';}
let worker, paired=false, ended=false, session=null, offers=[], queue=[], recent=[];
const send=(op,detail={})=>worker?.postMessage({op,...detail});
function touchSession(){
  if(!session)return;
  try{sessionStorage.setItem('glint-session',JSON.stringify({...session,expiry:Date.now()+900000}));}catch{}
}
function showMessage(message){text('message',message);hide('message',!message);}
let clipTimer,clipExpiry=0;
function clearIncoming(){
  clearTimeout(clipTimer);clipExpiry=0;
  byId('incoming').value='';hide('received-text');
}
function bridge(enabled){
  clearIncoming();
  byId('outgoing').value='';text('clipstatus','');hide('bridge',!enabled);
}
function gate(title,body){
  text('gate-title',title);text('gate-text',body);hide('gate',false);hide('transfer');hide('disconnect');
}
function disconnected(message){
  if(ended)return;
  ended=true;
  bridge(false);hide('photo');
  session=null;
  worker?.terminate();worker=null;
  try{sessionStorage.removeItem('glint-session');}catch{}
  hide('code-box');hide('leave');showMessage('');
  if(paired&&recent.some(r=>r.url)){
    text('status','Disconnected · Save your files below');
    byId('status').classList.add('paused');
    hide('disconnect');hide('send');hide('activity');hide('offers');hide('empty');
    byId('offers').parentElement.hidden=true;
    showMessage(message);return;
  }
  gate('Session ended',message);
}
function row(name,desc,glyph,state=''){
  const el=node('div','row');
  const icon=node('div','glyph '+state);
  icon.append(svg(glyph));
  const info=node('div','info');
  const label=node('strong',null,name);label.dir='auto';label.title=name;
  const description=node('small',null,desc);
  info.append(label,description);el.append(icon,info);
  return {el,info,description};
}
function action(label,handler,icon){
  const button=node('button','side');
  if(icon)button.append(svg(icon));
  else button.textContent=label;
  button.setAttribute('aria-label',label);
  button.onclick=handler;
  return button;
}
function renderOffers(){
  const list=byId('offers');list.replaceChildren();
  hide('empty',offers.length!==0);text('count',offers.length?String(offers.length):'');
  for(const [id,name,size] of offers){
    const {el}=row(name,fmt(size),type(name));
    const button=action('Get '+name,()=>send('get',{id,name,size}),'down');
    button.disabled=queue.some(q=>q.id===id);
    el.append(button);list.append(el);
  }
}
function renderQueue(){
  const list=byId('active');list.replaceChildren();hide('activity',!queue.length);
  text('queued',queue.length>1?(queue.length-1)+' queued':'');
  for(const [i,j] of queue.entries()){
    const active=!i&&(j.done||j.rate);
    const desc=i?'Queued · '+fmt(j.size):active?fmt(j.done)+' / '+fmt(j.size)+(j.rate?' · '+fmt(j.rate)+'/s':''):'Starting…';
    const {el,info,description}=row(j.name,desc,j.up?'up':'down');
    if(!i){
      description.id='detail';
      const p=node('progress');p.id='progress';p.max=j.size||1;p.value=j.done||0;
      p.setAttribute('aria-label',j.name);info.append(p);
    }
    el.append(action('Cancel '+j.name,()=>send('cancel',{id:j.id}),'close'));list.append(el);
  }
  renderOffers();
}
function updateProgress({id,done,total,rate}){
  if(queue[0]?.id!==id)return;
  queue[0].done=done;queue[0].rate=rate;
  text('detail',fmt(done)+' / '+fmt(total)+(rate?' · '+fmt(rate)+'/s':''));
  byId('progress').value=done;
}
function renderRecent(){
  const list=byId('history');list.replaceChildren();hide('past',!recent.length);
  for(const item of recent){
    const {el}=row(item.name,item.info+(item.error?'':' · '+fmt(item.size)),
      item.error?'close':item.url?'down':'check',item.error?'bad':'good');
    if(item.url){
      const a=node('a','side','Save');a.download=item.name;
      a.setAttribute('aria-label','Save '+item.name);
      a.href=item.url;el.append(a);
    }
    list.append(el);
  }
}
function clearHistory(){
  for(const r of recent)if(r.url)URL.revokeObjectURL(r.url);
  recent=[];renderRecent();
  if(ended)gate('Session ended','Open Glint on your PC to start another session.');
}
function trimBlobs(){
  let count=0,bytes=0;
  for(const r of recent)if(r.url){count++;bytes+=r.size||0;}
  for(let i=recent.length-1;i>0&&(count>16||bytes>268435456);i--){
    const r=recent[i];
    if(!r.url)continue;
    URL.revokeObjectURL(r.url);
    delete r.url;
    r.info='Removed from memory';
    count--;bytes-=r.size||0;
  }
}
function complete(p){
  touchSession();
  if(p.blob){
    p.url=URL.createObjectURL(p.blob);
    delete p.blob;
  }
  recent.unshift(p);
  trimBlobs();
  // Keep explicit Save links available even on mobile browsers that require
  // a fresh tap to download. Never auto-open a received file.
  if(recent.length>40){
    for(let i=recent.length-1;i>=0;i--){
      if(!recent[i].url){recent.splice(i,1);break;}
    }
  }
  renderRecent();
  if(p.url){
    const a=byId('history').querySelector('a');
    if(a)a.click();
  }
}
function event({data:p}){
  if(ended)return;
  switch(p.op){
    case 'pair':
      gate('Check the code','Compare these numbers with the ones on your PC.');
      text('code',p.code.slice(0,3)+' '+p.code.slice(3));
      hide('code-box',false);hide('leave',false);break;
    case 'ready':
      bridge(false);byId('photo').disabled=false;
      paired=true;touchSession();hide('gate');hide('disconnect',false);hide('transfer',false);
      text('status','Connected to your PC');
      byId('status').classList.remove('paused');byId('send').disabled=false;showMessage('');break;
    case 'list':offers=p.files;renderOffers();break;
    case 'queue':queue=p.pending;renderQueue();break;
    case 'progress':updateProgress(p);break;
    case 'complete':complete(p);break;
    case 'warning':showMessage(p.message);break;
    case 'bridge':bridge(p.enabled);break;
    case 'clipstatus':text('clipstatus',p.message);break;
    case 'clip':
      if(byId('bridge').hidden)break;
      clearIncoming();
      byId('incoming').value=p.text;hide('received-text',false);
      clipExpiry=Date.now()+60000;
      clipTimer=setTimeout(clearIncoming,60000);
      text('clipstatus','Review before copying.');break;
    case 'paused':
      bridge(false);byId('photo').disabled=true;
      if(!paired){gate('Reconnecting','Check that both devices are on the same Wi-Fi.');hide('code-box');}
      else{
        text('status','Reconnecting… Keep this page open.');
        byId('status').classList.add('paused');byId('send').disabled=true;
      }
      break;
    case 'end':disconnected(p.message);break;
  }
}
function start(){
  let secret=location.hash.slice(1),client;
  const valid=s=>/^[A-Za-z0-9_-]{43}$/.test(s);
  const tab=()=>btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16))))
    .replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
  try{
    const stored=JSON.parse(sessionStorage.getItem('glint-session'));
    if(stored&&Date.now()<stored.expiry&&(!secret||secret===stored.secret)){
      secret=stored.secret;client=stored.client;
    }
  }catch{}
  if(!valid(secret)){
    gate('Scan to connect','Open Quick settings in Glint, select Phone, then scan the QR code with your camera.');
    return;
  }
  if(!client)client=tab();
  session={secret,client};
  touchSession();
  try{history.replaceState(null,'','/');}catch{}
  const device=/iPhone|iPod/.test(navigator.userAgent)?'iPhone':
    (/iPad/.test(navigator.userAgent)||(navigator.platform==='MacIntel'&&navigator.maxTouchPoints>1))?'iPad':
    /Android/.test(navigator.userAgent)?'Android':'Phone';
  worker=new Worker('/worker.js');
  worker.onerror=()=>disconnected('Couldn’t start the transfer. Use your phone’s default browser and scan again.');
  worker.onmessage=event;
  send('start',{secret,device,client});
}
byId('leave').onclick=byId('disconnect').onclick=()=>send('stop');
byId('send').onclick=()=>byId('files').click();
byId('photo').onclick=()=>byId('camera').click();
byId('offer-text').onclick=()=>{
  const value=byId('outgoing').value;
  if(!value.trim()||new TextEncoder().encode(value).length>2048||/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/.test(value)){
    text('clipstatus','Use plain text up to 2 KiB.');return;
  }
  send('clip',{text:value});
  byId('outgoing').value='';
  text('clipstatus','Offering text…');
};
byId('revoke').onclick=()=>{bridge(false);send('revoke');};
byId('dismiss-text').onclick=clearIncoming;
byId('copy-text').onclick=async()=>{
  if(Date.now()>=clipExpiry)return clearIncoming();
  const input=byId('incoming');
  input.focus();input.select();input.setSelectionRange(0,input.value.length);
  try{
    // A local HTTP page normally has no Async Clipboard API.
    if(navigator.clipboard?.writeText)await navigator.clipboard.writeText(input.value);
    else if(!document.execCommand('copy'))throw Error();
    clearIncoming();text('clipstatus','Copied to your clipboard.');
  }catch{text('clipstatus','Long press the selected text and choose Copy.');}
};
byId('clear').onclick=clearHistory;
byId('camera').onchange=byId('files').onchange=e=>{
  const files=Array.from(e.target.files);
  e.target.value='';
  if(files.length){showMessage('');send('upload',{files});}
};
document.addEventListener('visibilitychange',()=>{
  if(clipExpiry&&Date.now()>=clipExpiry)clearIncoming();
  if(!document.hidden)send('resume');
});
window.addEventListener('pagehide',()=>bridge(false));
window.addEventListener('online',()=>send('resume'));
try{start();}catch{disconnected('Open this code in an up-to-date mobile browser.');}
