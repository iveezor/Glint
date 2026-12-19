// Keep cryptography, uploads, and download assembly off the UI thread.
'use strict';
importScripts('/vendor.js');
const enc = new TextEncoder();
const dec = new TextDecoder('utf-8', {fatal:true});
const notify = (op,detail={}) => postMessage({op,...detail});
const rand = n => crypto.getRandomValues(new Uint8Array(n));
const cat = (a,b) => {const data=new Uint8Array(a.length+b.length); data.set(a); data.set(b,a.length); return data;};
const keyBytes = text => Uint8Array.from(atob(text.replace(/-/g,'+').replace(/_/g,'/')),c=>c.charCodeAt(0));
let key, client, device, ws, aad, tx, rx, approved=false, online=false, ended=false;
let retryAt=0, attempts=0, generation=0, watchdog, retryTimer=null, lastRx=0;
let chunk=262144, credit=3145728;
let job=null;
let textEnabled=false;
const jobs=[];
const completedDownloads=new Map();

function cipher(seq,out){
  const nonce = new Uint8Array(24);
  nonce.set(out?aad.subarray(16):aad.subarray(0,16));
  const v=new DataView(nonce.buffer);
  v.setUint32(16,seq>>>0,true);
  v.setUint32(20,Math.floor(seq/4294967296),true);
  return GlintCipher.xchacha20poly1305(key,nonce,aad);
}
function frame(plain) {
  if(!ws||ws.readyState!==1||!aad)return false;
  try{ws.send(cipher(tx++,true).encrypt(plain));return true;}
  catch{return false;}
}
function send(op,properties={}) {
  return frame(cat(new Uint8Array([0]),enc.encode(JSON.stringify({op,...properties}))));
}
function end(message) {
  if(ended)return;
  ended=true;
  online=false;
  generation++;
  clearInterval(watchdog);
  clearTimeout(retryTimer);retryTimer=null;
  if(ws)ws.close();
  if(key)key.fill(0);
  jobs.length=0;
  completedDownloads.clear();
  job=null;
  notify('end',{message});
}
function lost(s) {
  if(s!==ws||ended)return;
  generation++;
  ws=null;
  online=false;
  textEnabled=false;
  aad=null;
  if(!retryAt)retryAt=Date.now();
  if(Date.now()-retryAt > (approved?82000:14000)){
    end('Open Phone transfer in Glint and scan a fresh code on the same Wi-Fi.');
    return;
  }
  notify('paused');
  clearTimeout(retryTimer);
  retryTimer=setTimeout(()=>{retryTimer=null;connect();},Math.min(3000,250*Math.pow(1.6,attempts++)));
}
function connect() {
  if(ended||ws)return;
  clearTimeout(retryTimer);retryTimer=null;
  const s=ws=new WebSocket('ws://'+location.host+'/wire');
  s.binaryType='arraybuffer';
  let proved=false;
  const timer=setTimeout(()=>{if(!proved&&s===ws){s.close();lost(s);}},6000);
  s.onmessage=e=>{
    if(ended||s!==ws)return;
    try{
      lastRx=Date.now();
      const bytes=new Uint8Array(e.data);
      if(!aad){
        if(bytes.length!==16||!(bytes[0]&128))throw Error('challenge');
        const prefix=rand(16);
        prefix[0]&=127;
        aad=cat(bytes,prefix);
        tx=0;rx=0;
        if(s.readyState!==1)return;
        try{s.send(cat(prefix,cipher(tx++,true).encrypt(enc.encode(JSON.stringify({client,device})))));}catch{}
        return;
      }
      const plain=cipher(rx++,false).decrypt(bytes);
      proved=true;
      clearTimeout(timer);
      if(plain[0]===0) control(JSON.parse(dec.decode(plain.subarray(1))));
      else if(plain[0]===1&&plain.length>5) download(plain);
      else throw Error('frame');
    } catch {end('Transfer stopped. Verify your Wi-Fi and pair again.');}
  };
  s.onerror=()=>s.close();
  s.onclose=()=>{clearTimeout(timer);lost(s);};
}
function started(){
  retryAt=attempts=0;
  online=true;
}
function control(p) {
  switch(p.op){
    case 'pair':
      started();
      notify('pair',{code:p.code});return;
    case 'ready':
      started();
      textEnabled=false;
      approved=true;
      chunk=Math.min(262144,p.chunk);
      credit=Math.min(4194304,p.window);
      if(chunk<1||credit<chunk)throw Error('bad parameters');
      notify('ready');
      if(p.active!==null&&p.active!==job?.id){
        if(completedDownloads.has(p.active)){
          const offset=completedDownloads.get(p.active);
          send('get',{id:p.active,offset});
          send('ack',{id:p.active,offset});
        }else send('cancel',{id:p.active});
      }
      if(job)request(job);else next();
      return;
    case 'list': notify('list',{files:p.files});return;
    case 'bridge':
      textEnabled=approved&&p.enabled===true;
      notify('bridge',{enabled:textEnabled});return;
    case 'clip':if(textEnabled)notify('clip',{text:p.text});return;
    case 'clipstatus':if(textEnabled)notify('clipstatus',{message:p.message});return;
    case 'end':end(p.message);return;
    case 'pong':return;
  }
  if(!job||p.id!==job.id)return;
  const j=job;
  switch(p.op){
    case 'put':
      if(!j.up||p.offset>j.size)throw Error('offset');
      j.done=j.cursor=p.offset;
      progress(true);pump(j);break;
    case 'get':
      if(j.up||p.size!==j.size||p.offset!==j.done)throw Error('offset');
      if(!j.size||j.done===j.size)completeDownload(j);
      else progress(true);
      break;
    case 'ack':
      if(!j.up||p.offset<j.done||p.offset>j.cursor)throw Error('ack');
      j.done=p.offset;progress();pump(j);break;
    case 'saved':complete({name:p.name,info:'Saved to Downloads'});break;
    case 'error':complete({error:true,info:p.message});break;
    case 'cancel':complete({error:true,info:'Cancelled'});break;
  }
}
function enqueue(item){
  if(jobs.some(j=>j.id===item.id)||job?.id===item.id)return;
  if((job?1:0)+jobs.length>=256){
    notify('warning',{message:item.up?'Send up to 256 files at a time.':'Queue up to 256 files at a time.'});
    return;
  }
  jobs.push({...item,done:0,cursor:0,rate:0,parts:[],batch:[],batchSize:0});
}
function publish(){
  const pending=[...(job?[job]:[]),...jobs].map(({id,name,size,up,done,rate})=>({id,name,size,up,done:done||0,rate:rate||0}));
  notify('queue',{pending});
}
function next(){
  if(job||!approved||ended||!online||!jobs.length)return;
  job=jobs.shift();
  publish();
  request(job);
}
function request(j){
  j.busy=false;
  j.sample=performance.now();
  j.start=j.done;
  j.rate=0;
  j.updated=0;
  if(j.up)send('put',{id:j.id,name:j.name,size:j.size});
  else send('get',{id:j.id,offset:j.done});
  progress(true);
}
function progress(force=false){
  const j=job, now=performance.now();
  if(!force&&now-j.updated<90&&j.done<j.size)return;
  if(now-j.sample>=200){
    const rate=1000*(j.done-j.start)/(now-j.sample);
    j.rate=j.rate ? j.rate*.68+rate*.32:rate;
    j.sample=now;j.start=j.done;
  }
  j.updated=now;
  notify('progress',{id:j.id,done:j.done,total:j.size,rate:j.rate});
}
async function pump(j) {
  if(j.busy||!online||job!==j)return;
  const session=generation;
  j.busy=true;
  try{
    while(j.cursor<j.size&&j.cursor-j.done<credit&&online&&job===j&&session===generation) {
      const part=await j.file.slice(j.cursor,j.cursor+chunk).arrayBuffer();
      if(job!==j||!online||session!==generation)return;
      if(!part.byteLength)throw Error('empty read');
      const plain=new Uint8Array(5+part.byteLength);
      plain[0]=1;
      new DataView(plain.buffer).setUint32(1,j.id,true);
      plain.set(new Uint8Array(part),5);
      if(!frame(plain))return;
      j.cursor+=part.byteLength;
    }
  }catch{
    if(ws?.readyState===1&&job===j&&session===generation){
      send('cancel',{id:j.id});complete({error:true,info:'Could not read this file. Select it again.'});
    }
  }finally{if(session===generation)j.busy=false;}
}
function download(plain) {
  const id=new DataView(plain.buffer,plain.byteOffset,plain.byteLength).getUint32(1,true);
  const j=job;
  if(!j||j.up||j.id!==id)return;
  const data=plain.subarray(5);
  if(j.done+data.length>j.size||data.length>chunk)throw Error('length');
  j.batch.push(data);
  j.done+=data.length;
  j.batchSize+=data.length;
  // Transfer complete blocks to browser-managed Blob storage.
  if(j.batchSize>=4194304){j.parts.push(new Blob(j.batch));j.batch=[];j.batchSize=0;}
  if(j.done===j.size)completeDownload(j);
  else {send('ack',{id,offset:j.done});progress();}
}
function completeDownload(j) {
  if(j.batchSize)j.parts.push(new Blob(j.batch));
  const blob=new Blob(j.parts,{type:'application/octet-stream'});
  if(blob.size!==j.size)throw Error('file size');
  completedDownloads.set(j.id,j.size);
  if(completedDownloads.size>64)completedDownloads.delete(completedDownloads.keys().next().value);
  send('ack',{id:j.id,offset:j.size});
  complete({blob,info:'Ready to save'});
}
function complete(result){
  if(!job)return;
  notify('complete',{id:job.id,name:job.name,size:job.size,up:job.up,...result});
  job=null;
  if(jobs.length)next();else publish();
}
onmessage=({data:p})=>{
  if(ended)return;
  try{
    if(p.op==='start'&&!key){
      key=keyBytes(p.secret);client=p.client;device=p.device;
      connect();
      watchdog=setInterval(()=>{
        if(!approved||!online||!ws)return;
        if(Date.now()-lastRx>28000){const old=ws; old.close();lost(old);}
        else if(Date.now()-lastRx>8000&&ws.readyState===1){try{send('ping');}catch{}}
      },4500);
    }else if(p.op==='stop'){
      if(online&&ws?.readyState===1)send('bye');
      end('Disconnected from Glint.');
    }else if(p.op==='resume'){
      if(!ws&&!ended&&key){clearTimeout(retryTimer);retryTimer=null;connect();}
      else if(online&&approved&&ws?.readyState===1)send('ping');
    }else if(p.op==='clip'&&approved&&online&&textEnabled){
      if(!send('clip',{text:p.text}))notify('clipstatus',{message:'Connection interrupted.'});
    }else if(p.op==='revoke'&&approved&&online){
      textEnabled=false;send('revoke');
    }else if(p.op==='upload'&&approved){
      for(const file of p.files){
        const id=(new DataView(rand(4).buffer).getUint32(0)|0x80000000)>>>0;
        enqueue({id,name:file.name,size:file.size,file,up:true});
      }
      publish();next();
    }else if(p.op==='get'&&approved){
      enqueue({id:p.id,name:p.name,size:p.size,up:false});
      publish();next();
    }else if(p.op==='cancel'){
      if(job?.id===p.id){
        if(online)send('cancel',{id:p.id});
        complete({error:true,info:'Cancelled'});
      }else{
        const i=jobs.findIndex(j=>j.id===p.id);
        if(i>=0)jobs.splice(i,1);
        publish();
      }
    }
  }catch{end('This session ended. Open a new QR code in Glint.');}
};
