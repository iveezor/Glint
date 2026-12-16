import {createHash} from 'node:crypto';
import {setTimeout as sleep} from 'node:timers/promises';
export const home = 'https://github.com/iveezor/Glint';
const endpoint = 'https://api.github.com/repos/iveezor/Glint/releases';
export const digest = v => createHash('sha256').update(JSON.stringify(v)).digest('hex');
const check = (ok,msg) => { if (!ok) throw Error(msg); };

async function pageOfReleases(page,transport,wait) {
  const token=process.env.GH_TOKEN;
  check(token,'Missing read-only Actions token');
  const headers={'User-Agent':'DCode-Glint/1.1',Accept:'application/vnd.github+json',
    Authorization:'Bearer '+token};
  for(let attempt=0;attempt<3;attempt++) {
    let res;
    try {
      res=await transport(endpoint+'?per_page=100&page='+page,{
        headers, redirect:'error', signal:AbortSignal.timeout(20000)
      });
      if(res.ok) return await res.json();
    } catch {
      if(attempt===2) throw Error('GitHub release request failed after three attempts');
    }
    const status=res?.status;
    const delay=Number(res?.headers.get('retry-after')) ||
      (status===403 || status===429 ? 60 : 2**(attempt+1));
    if(attempt===2 || delay>90 || (res && !res.ok && status!==403 && status!==429 && status<500))
      throw Error('GitHub HTTP '+status+' (remaining '+(res?.headers.get('x-ratelimit-remaining')??'unknown')+')');
    console.log('Retrying GitHub release read after '+delay+' seconds.');
    await wait(delay*1000);
  }
}

export async function fetchReleases(transport=fetch,wait=sleep) {
  const releases=new Map();
  for(let page=1;page<=20;page++) {
    const rows=await pageOfReleases(page,transport,wait);
    check(Array.isArray(rows),'Unexpected GitHub response');
    for(const r of rows) {
      if(r.draft || !r.published_at) continue;
      check(Number.isSafeInteger(r.id) && r.id>0 && Number.isFinite(Date.parse(r.published_at)) &&
        typeof r.tag_name==='string' && Array.isArray(r.assets) &&
        r.html_url?.startsWith(home+'/releases/tag/'),'Invalid release identity');
      // Include public previews and stable releases. Drafts are excluded above.
      releases.set(r.id,r);
    }
    if(rows.length<100) return [...releases.values()].sort((a,b)=>Date.parse(a.published_at)-Date.parse(b.published_at)||a.id-b.id);
  }
  throw Error('Too many release pages. Review pagination before syncing.');
}

function clip(s,n) {
  if(s.length<=n) return s;
  const cut=s.slice(0,n-1).replace(/\s+\S*$/,'').replace(/[\ud800-\udbff]$/,'');
  return cut+'…';
}
function clean(str) {
  return String(str||'').replace(/!\[[^\]]*\]\([^)]*\)/g,'')
    .replace(/\[([^\]]*)\]\([^)]*\)/g,'$1').replace(/https?:\/\/\S+/gi,'')
    .replace(/[<>@\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g,' ')
    .replace(/[*_~\x60|\\]/g,'').replace(/\s+/g,' ').trim();
}
export function highlights(body) {
  const out=[];
  let fenced=false;
  for (let line of (body||'').split(/\r?\n/)) {
    line=line.trim();
    if (/^(\x60{3}|~~~)/.test(line)) { fenced=!fenced; continue; }
    if (!line||fenced||line.startsWith('|')) continue;
    const value=clean(line.replace(/^(?:#+\s*|[-+*]\s+|\d+\.\s+)/,''));
    if (/^(?:On \d+\.\d+|Upgrading from|Install(?:ation)?\b|Downloads?\b|Desktop downloads|Full Changelog|Checksums?\b|SHA256|Setup and verification)/i.test(value)) break;
    if (!value || /^(?:Glint\s+v?\d|v?\d+\.\d+\.\d+$|What's (new|changed)$|Release notes$)/i.test(value)) continue;
    out.push(value);
    if (out.join('').length>=1280 || out.length===10) break;
  }
  return clip(out.join('\n'),1250)||'See the GitHub release for the complete change list.';
}
function downloads(r) {
  const prefix=home+'/releases/download/'+encodeURIComponent(r.tag_name)+'/';
  const assets=r.assets.filter(a=>a.state==='uploaded' && /^[\w.+-]+$/.test(a.name)
    && a.browser_download_url===prefix+a.name && a.browser_download_url.length<450);
  const setup=assets.find(a=>/^glint.*\.msi$/i.test(a.name)&&!/(?:arm64|x86(?!_64)|win32)/i.test(a.name));
  const sums=assets.find(a=>/^SHA256SUMS\.txt$/i.test(a.name));
  const message=setup?'[Download the Windows 11 x64 installer]('+setup.browser_download_url+')':'See the GitHub release for available files.';
  return message+(sums?'   ·   [Checksums]('+sums.browser_download_url+')':'')+
    '\n\nQuit Glint before installing. Check the download against the published checksum when available.';
}
export function card(r,key) {
  const preview=r.prerelease?'Preview':'Release';
  const stamp='<t:'+Math.floor(Date.parse(r.published_at)/1000)+':D>';
  const tag=clip(clean(r.tag_name),90);
  const title=clip(clean(r.name),140);
  const heading=title && title.includes(tag.replace(/^v/,'')) ? (/^glint\b/i.test(title)?title:'Glint '+title) : 'Glint '+tag;
  const main=key==='releases'?downloads(r):highlights(r.body);
  const body='## '+(key==='releases'?heading:'What changed in Glint '+tag)+'\n-# '+preview+'   ·   '+stamp+'\n\n'+main;
  const link=(label,url)=>'['+label+']('+url+')';
  const target=/^[a-zA-Z0-9._+-]+$/.test(r.tag_name) && r.html_url.length<=500?r.html_url:home+'/releases';
  const buttons=key==='releases'?[link('Release on GitHub',target),link('Setup and verification',home+'#install-glint')]:
    [link('Full release',target),link('All release notes',home+'/releases')];
  return {components:[{type:17,accent_color:0x80dfff,components:[
    {type:12,items:[{media:{url:'attachment://'+key+'.jpg'},description:'Glint '+key}]},
    {type:10,content:body+'\n\n'+buttons.join('   ·   ')}
  ]}],allowed_mentions:{parse:[]}};
}
