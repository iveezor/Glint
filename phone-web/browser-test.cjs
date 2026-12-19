'use strict';
const path=require('node:path'),fs=require('node:fs'),crypto=require('node:crypto'),assert=require('node:assert/strict'),http=require('node:http'),events=require('node:events');
const {spawn}=require('node:child_process');
const {setTimeout:wait}=require('node:timers/promises');
const pw=require('playwright-core');
const engine=process.argv[2]||'chromium';
const ios=engine==='webkit';
assert.ok(['chromium','webkit'].includes(engine),'Select chromium or webkit');
const app=path.resolve(__dirname,'..');
const scratch=path.join(app,'target','phone-test');
fs.mkdirSync(scratch,{recursive:true});
const root=fs.mkdtempSync(path.join(scratch,'session-')), inside=f=>path.join(root,f);
const out=inside('out'),downloads=inside('in');
fs.mkdirSync(out);
const saved=inside('saved.bin');
const env={...process.env,GLINT_PHONE_QA:root};
const args=['--exact','phone::qa::loopback_browser','--ignored','--nocapture'];
const child=spawn('cargo',['test','--release','--locked','--',...args],{cwd:app,env,windowsHide:true});
let log='';child.stdout.on('data',b=>log+=b);child.stderr.on('data',b=>log+=b);
let logDone=events.once(child,'close');
const check=async (fn,label,ms=15000)=>{
  const start=performance.now();
  while(performance.now()-start<ms){
    let r;try{r=fn()}catch{}
    if(r)return r;
    if(child.exitCode!==null)break;
    await wait(28);
  }
  throw Error('Timeout '+label+' '+JSON.stringify(state())+' '+log.slice(-380));
};
function state(){try{return JSON.parse(fs.readFileSync(inside('state.json'),'utf8'));}catch{return {};}}
async function action(cmd){
  await check(()=>!fs.existsSync(inside('action')),'action consumed');
  fs.writeFileSync(inside('instruction'),cmd);
  fs.renameSync(inside('instruction'),inside('action'));
  await check(()=>!fs.existsSync(inside('action')),'action received');
}
const sha=buf=>crypto.createHash('sha256').update(buf).digest('hex');
const fail=[];
let browser,ctx,page;
async function snap(where) {
  if(process.env.GLINT_PHONE_SHOTS&&!ios)await page.screenshot({path:inside(engine+'-'+where+'.png'),fullPage:true,caret:'initial'});
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>window.innerWidth),false,'horizontal overflow');
}
function get(url,headers={}){return new Promise((resolve,reject)=>{
  const req=http.request(url,{headers},res=>{let body='';res.on('data',b=>body+=b);res.on('end',()=>resolve({code:res.statusCode,body,headers:res.headers}));});
  req.on('error',reject);req.end();
});}
const run=async()=>{
  console.log('Starting browser fixture',engine,path.basename(root));
  const link=await check(()=>fs.existsSync(inside('url'))&&fs.readFileSync(inside('url'),'utf8'),'loopback',180000);
  assert.ok(link.startsWith('http://127.0.0.1:'));
  const host=new URL(link).origin;
  const site=await get(host+'/');
  assert.equal(site.code,200);assert.equal(site.headers['cache-control'],'no-store');assert.ok(!site.body.includes(link.split('#')[1]));
  for(const p of ['/in','/out','/desktop.ini','/../Cargo.toml','/%2e%2e%2fCargo.toml','/files'])assert.equal((await get(host+p)).code,404);
  assert.equal((await get(host+'/',{Host:'incorrect.test'})).code,403);
  assert.equal((await get(host+'/wire',{Origin:'http://incorrect.test'})).code,403);
  console.log('Origin, Host, no-store, no path access passed');
  browser=await pw[engine].launch({headless:true,...(!ios&&process.env.GLINT_CHROME?{executablePath:process.env.GLINT_CHROME}:{})});
  ctx=await browser.newContext({...(ios?pw.devices['iPhone 14']:pw.devices['Pixel 7']),viewport:{width:390,height:844},acceptDownloads:true,deviceScaleFactor:2});
  await ctx.route('**/*',r=>{const url=r.request().url();if(url.startsWith(host+'/')||url.startsWith('blob:'))return r.continue(); fail.push('unexpected request');return r.abort();});
  page=await ctx.newPage();
  page.setDefaultTimeout(12000);
  page.on('pageerror',e=>fail.push(e.message));
  // WebKit on Windows reports the fixture's hard TCP disconnect as a
  // console error. Allow one exact diagnostic for this socket while the
  // fixture is forcing a drop. Other console errors still fail the test.
  const resetMessage="WebSocket connection to '"+host.replace(/^http:/,'ws:')+"/wire' failed: WebSocket network error: error code 56";
  let forcingDrop=false;
  page.on('console',m=>{
    if(m.type()!=='error')return;
    if(ios&&forcingDrop&&m.text()===resetMessage){
      forcingDrop=false;
      console.log('WebKit reported the injected connection reset');
      return;
    }
    fail.push(m.text().split('#')[0].slice(0,200));
  });
  async function interrupt(label,whileOffline){
    forcingDrop=true;
    try{
      await action('drop');
      await check(()=>state().online===false,label+' observed loss');
      const checkpoint=state().bytes;
      if(whileOffline)await whileOffline();
      await check(()=>state().online===true,label+' reconnected');
      return checkpoint;
    }finally{forcingDrop=false;}
  }
  page.on('worker',w=>w.on('close',()=>{}));
  const t0=performance.now();
  await page.goto(link);
  await page.locator('#code-box').waitFor({state:'visible'});
  await check(()=>state().stage==='Confirm','pair request');
  console.log('Time to pairing code (local)',Math.round(performance.now()-t0),'ms',state().device);
  assert.equal(await page.locator('#code').textContent().then(v=>Number(v.replace(/\D/g,''))),state().code);
  assert.ok(!page.url().includes('#'));
  await action('wrong');await wait(160);
  assert.equal(state().stage,'Confirm');
  assert.equal(await page.locator('#transfer').isVisible(),false);
  await snap('pair');
  await action('approve');
  await page.locator('#send').waitFor({state:'visible'});
  await snap('send');
  console.log('Correct code approval required');
  const other=await ctx.newPage();
  await other.goto(link);
  await other.locator('#gate-text').filter({hasText:'Another phone'}).waitFor({timeout:12000});
  await other.close();
  assert.ok(state().online);
  console.log('Second browser rejected');
  // Synthetic offers only. Do not read or change either host clipboard.
  assert.equal(await page.locator('#bridge').isVisible(),false);
  await action('send-text');
  await wait(120);
  assert.equal(await page.locator('#incoming').inputValue(),'');
  await action('enable-text');
  await page.locator('#bridge').waitFor();
  await page.locator('#outgoing').fill('Phone 🪄\nשלום');
  await page.locator('#offer-text').click();
  await check(()=>state().textPending,'pending text');
  assert.equal(await page.locator('#outgoing').inputValue(),'');
  await action('dismiss-text');
  await check(()=>!state().textPending,'dismiss text');
  await action('send-text');
  await page.locator('#incoming').waitFor();
  assert.equal(await page.locator('#incoming').inputValue(),'Glint 🪄\nשלום');
  await page.locator('#revoke').click();
  await check(()=>!state().textEnabled,'phone revoked text');
  assert.equal(await page.locator('#incoming').inputValue(),'');
  await action('enable-text');
  await page.locator('#bridge').waitFor();
  await page.locator('#outgoing').fill('discard on disconnect');
  await page.locator('#offer-text').click();
  await check(()=>state().textPending,'second offer');
  await interrupt('text');
  await check(()=>!state().textPending&&!state().textEnabled&&state().online,'reconnect clears text');
  await page.locator('#bridge').waitFor({state:'hidden'});
  console.log('Manual text, Unicode, dismissal, revoke and reconnect passed');
  const tiny=[{name:'photo.txt',mimeType:'text/plain',buffer:Buffer.from('🌈 a')},{name:'photo.txt',mimeType:'text/plain',buffer:Buffer.from('שלום b')},{name:'שלום 📷.bin',mimeType:'application/octet-stream',buffer:Buffer.alloc(0)}];
  await page.locator('#files').setInputFiles(tiny);
  await check(()=>state().received===3,'three uploads');
  for(const [i,name] of ['photo.txt','photo (2).txt','שלום 📷.bin'].entries()){
    assert.equal(sha(fs.readFileSync(path.join(downloads,name))),sha(tiny[i].buffer));
    assert.ok(fs.readFileSync(path.join(downloads,name+':Zone.Identifier'),'utf8').includes('ZoneId=3'));
  }
  console.log('Multi-select, duplicates, empty file, Unicode, Zone.Identifier passed');
  const mb=+(process.env.GLINT_BENCH_MIB||64),payload=crypto.randomBytes(mb*1024*1024);
  const source=path.join(out,'Coastline 2026.zip');
  fs.writeFileSync(source,payload);
  const sha256=sha(payload);
  const upStart=performance.now();
  await page.locator('#files').setInputFiles(source);
  await page.locator('#progress').waitFor({state:'visible'});
  await snap('progress');
  if(process.env.GLINT_RECONNECT!=='0'){
    await check(()=>state().bytes>0,'upload started');
    const checkpoint=await interrupt('upload');
    assert.ok(state().bytes>=checkpoint||state().received===4,'upload resumed without rewinding');
    console.log('Upload reconnected at byte',checkpoint);
  }
  await check(()=>state().received===4,'upload',60000);
  const upTime=performance.now()-upStart;
  assert.equal(sha(fs.readFileSync(path.join(downloads,'Coastline 2026.zip'))),sha256);
  console.log('Upload',mb,'MiB',Math.round(upTime),'ms',+(mb*1000/upTime).toFixed(1),'MiB/s byte-identical');
  await action('offer');
  await page.locator('#offers button').first().waitFor();
  await snap('offer');
  for(const [w,h] of [[320,568],[430,932],[844,390]]){await page.setViewportSize({width:w,height:h});await snap('width'+w);}
  await page.setViewportSize({width:390,height:844});
  const downStart=performance.now();
  const event=page.waitForEvent('download',{timeout:60000});
  await page.locator('#offers button').first().click();
  if(process.env.GLINT_RECONNECT!=='0'){
    await check(()=>state().bytes>0,'download started');
    const checkpoint=await interrupt('download');
    assert.ok(state().bytes>=checkpoint||state().sent===1,'download resumed without rewinding');
    console.log('Download reconnected at byte',checkpoint);
  }
  const download=await event;
  await download.saveAs(saved);
  const downTime=performance.now()-downStart;
  assert.equal(sha(fs.readFileSync(saved)),sha256);
  await check(()=>state().sent===1,'PC send');
  console.log('Download',mb,'MiB',Math.round(downTime),'ms',+(mb*1000/downTime).toFixed(1),'MiB/s byte-identical');
  await snap('done');
  await page.locator('#files').setInputFiles(source);
  await check(()=>state().bytes>0,'cancel underway');
  if(process.env.GLINT_RECONNECT!=='0'){
    await interrupt('cancel',()=>action('cancel'));
  }else{
    await action('cancel');
  }
  await check(()=>state().bytes===null&&!fs.readdirSync(downloads).some(f=>f.endsWith('.part')),'partial deleted');
  await page.locator('#history').getByText(/Cancelled/).first().waitFor();
  await check(()=>state().online,'back after cancel');
  await page.locator('#files').setInputFiles(tiny[0]);
  await check(()=>state().received===5,'post-cancel upload');
  console.log('PC cancellation, cleanup and next upload passed');
  await action('offer');
  await page.locator('#offers button').first().waitFor();
  await action('remove');
  await page.locator('#offers button').first().waitFor({state:'detached'});
  await page.locator('#disconnect').click();
  await check(()=>child.exitCode!==null,'stopped listener',14000);
  assert.equal(child.exitCode,0);
  let refused=false;try{await get(host+'/');}catch{refused=true;}
  assert.ok(refused,'listener stopped');
  assert.deepEqual(fail,[]);
  console.log('Offer revocation, listener shutdown, no external requests, no script errors passed');
  for(let f of [source,saved,path.join(downloads,'Coastline 2026.zip')]){
    if(fs.existsSync(f)&&sha(fs.readFileSync(f))===sha256)fs.unlinkSync(f);
  }
};
run().catch(async e=>{
  console.log('FAILED',String(e).replace(/#[\w-]{43}/g,'#[redacted]'),JSON.stringify(state()),JSON.stringify(fail));
  if(page&&!page.isClosed()){console.log((await page.locator('body').innerText()).slice(0,650));await snap('failed').catch(()=>{});}
  process.exitCode=1;
}).finally(async()=>{
  if(browser)await browser.close();
  fs.writeFileSync(inside('stop'),'');
  if(child.exitCode===null)await logDone;
  if(fs.existsSync(inside('url')))fs.unlinkSync(inside('url'));
  if(child.exitCode!==0)console.log(log.slice(-900));
  if(!process.exitCode&&!process.env.GLINT_PHONE_SHOTS){
    const expected=path.join(fs.realpathSync(scratch),path.basename(root));
    if(!path.basename(root).startsWith('session-')||fs.realpathSync(root)!==expected)throw Error('Unexpected fixture location');
    fs.rmSync(root,{recursive:true});
  }
});
