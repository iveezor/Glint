import test from 'node:test';
import assert from 'node:assert/strict';
import {home, digest, fetchReleases, card} from './feed.mjs';

const tag='v0.12.0', msi='Glint-0.12.0-Windows11-x64.msi';
const asset=name=>({name,state:'uploaded',browser_download_url:home+'/releases/download/'+tag+'/'+name});
const release={id:987,tag_name:tag,html_url:home+'/releases/tag/'+tag,published_at:'2026-12-17T00:00:00Z',
  name:'Glint 0.12.0',assets:[asset(msi),asset('SHA256SUMS.txt')],body:'## Changes\n- New keyboard shortcut\n- Window fix\n\n## Install\nHow to install'};
const content=(r,name)=>card(r,name).components[0].components[1].content;
test('Windows 11 download and changelog render different messages with no pings',()=>{
 const a=content(release,'releases'), b=content(release,'changelog');
 assert(a.includes(msi)&&a.includes('SHA256SUMS.txt')&&a.includes('Windows 11 x64'));
 assert(b.includes('New keyboard shortcut')&&!b.includes('How to install'));
 assert(!content({...release,body:'@everyone <@123>'},'changelog').includes('@'));
 assert.deepEqual(card(release,'releases').allowed_mentions.parse,[]);
 assert(content({...release,prerelease:true},'releases').includes('Preview'));
});
test('reject foreign, incomplete and incompatible downloads',()=>{
 for(const bad of [{...asset(msi),browser_download_url:'https://example.org/'+msi},{...asset(msi),state:'open'},asset('Glint-win32.msi'),asset('Glint-arm64.msi')]){
   assert(!content({...release,assets:[bad]},'releases').includes('.msi'));
 }
});
test('drafts excluded, release edits change only the matching receipt',async()=>{
 process.env.GH_TOKEN='test';
 const result=await fetchReleases(async()=>Response.json([release,{...release,id:1023,draft:true},release]));
 assert.deepEqual(result,[release]);
 const next={...release,body:'Different changes'};
 for (const key of ['releases','changelog']) {
   assert.equal(digest(card(release,key))===digest(card(next,key)),key==='releases');
 }
});
