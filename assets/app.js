'use strict';
const main=document.querySelector('main'), header=document.querySelector('header');
const routes={'/':'home','/drive':'drive','/processes':'processes','/speedtest':'speed','/settings':'settings'};
let lang=localStorage.getItem('lang') || document.cookie.match(/(?:^|; )lang=(ja|en)/)?.[1] || document.documentElement.lang;
let dict;
const t=k=>dict[lang][k] ?? k;
function el(tag,...children){
  const n=document.createElement(tag);
  n.append(...children.map(c=>c??'—'));
  return n;
}
function link(url,label){
  const a=el('a',label);
  a.href=url;
  if(location.pathname===url)a.className='active';
  return a;
}
function table(headers,rows){
  const node=el('table');
  if(headers.length)node.append(el('tr',...headers.map(k=>el('th',t(k)))));
  for(const row of rows)node.append(el('tr',...row.map(v=>el('td',v))));
  return node;
}
const fields=rows=>table([],rows.map(([k,v])=>[t(k),v]));
const fmt=(v,u='')=>v==null?'—':v.toLocaleString(lang,{maximumFractionDigits:2})+u;
function bytes(v){
  if(v==null)return '—';
  const i=Math.min(4,Math.max(0,Math.floor(Math.log10(v||1)/3)));
  return fmt(v/1000**i,' '+['B','kB','MB','GB','TB'][i]);
}
const stamp=v=>new Date(v*1000).toLocaleString(lang);
async function api(path,body){
  const r=await fetch('/api/'+path,body===undefined?{}:{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
  if(!r.ok)throw Error((await r.json().catch(()=>({}))).error||r.status);
  return r.json();
}
function error(e){const p=el('p',t('error'),' ',e.message);p.className='warn';main.prepend(p);}
function button(key,action){
  const b=el('button',t(key));b.type='button';
  b.onclick=async()=>{b.disabled=true;try{await action();}catch(e){error(e);}finally{b.disabled=false;}};
  return b;
}
function select(keys,value){
  const s=el('select');
  for(const k of keys){const o=el('option',t(k));o.value=k;s.append(o);}
  s.value=value;return s;
}
function grid(){const g=el('div');g.className='grid';main.append(g);return g;}
function card(d){
  const e=d.estimate;
  const box=el('section',el('h2',link('/drive?serial='+encodeURIComponent(d.serial),d.name)),el('small',d.serial));
  if(d.warning||d.excluded){const p=el('p',t(d.excluded?'excluded':'warning'));p.className='warn';box.append(p);}
  box.append(fields([['capacity',bytes(d.capacity_bytes)],['total',bytes(d.total)],['consumed',fmt(e.consumed,'%')],['wear',fmt(d.percentage_used??d.wear_percent,'%')],['avg7',bytes(e.average[1])],['days',fmt(e.days)],['eta',e.eta],['temperature',fmt(d.temperature_c,' °C')]]));
  if(e.tbw==null)box.append(el('p',t('assumption')));
  if(e.short)box.append(el('p',t('short')));
  if(d.lifetime_written_bytes==null)box.append(el('p',t('observed'),' ',stamp(d.first_seen)));
  return box;
}
function ranking(rows){return el('section',table(['name','exe','writes'],rows.map(p=>[p.name,p.exe_path,bytes(p.bytes)])),el('p',t('demand')));}
async function home(){
  main.append(button('refresh',async()=>{await api('smart/refresh',{});location.reload();}));
  const g=grid();
  const drives=await api('drives');
  if(!drives.length)g.append(el('p',t('empty')));
  for(const d of drives)g.append(card(d));
  main.append(el('h2',t('top')),ranking(await api('processes?range=today')));
}
async function detail(){
  const d=await api('drive'+location.search),e=d.estimate;
  grid().append(card(d),el('section',fields([['model',d.model],['serial',d.serial],['firmware',d.firmware],['device',d.device_name],['hours',d.power_on_hours],['cycles',d.power_cycles],['status',d.exit_status],['tbw',e.tbw],['remaining',bytes(e.remaining)],['avg1',bytes(e.average[0])],['avg30',bytes(e.average[2])]]),el('p',t(e.tbw==null?'formula600':'formula')),el('p',t('note'))));
  const max=Math.max(1,...d.daily.map(r=>r.written_bytes));
  main.append(el('section',el('h2',t('daily')),table(['date','writes',''],d.daily.map(r=>{
    const bar=el('progress');bar.max=max;bar.value=r.written_bytes;
    return [r.date,bytes(r.written_bytes),bar];
  }))));
  const smart=el('section',el('h2',t('smart')));
  const attrs=d.json?.ata_smart_attributes?.table;
  if(attrs){
    if(d.wear_percent==null&&d.lifetime_written_bytes==null)smart.append(el('p',t('unknown')));
    smart.append(table(['ID','name','value','worst','threshold','raw'],attrs.map(a=>[a.id,a.name,a.value,a.worst,a.thresh,a.raw.string??a.raw.value])));
  }else if(!d.json?.nvme_smart_health_information_log)smart.append(el('p',t('unavailable')));
  smart.append(el('pre',JSON.stringify(d.json,null,2)));main.append(smart);
}
async function processes(){
  const range=select(['24h','7d','30d'],'24h');main.append(range);
  const list=el('div');main.append(list);
  const update=async()=>list.replaceChildren(ranking(await api('processes?range='+range.value)));
  range.onchange=()=>update().catch(error);await update();
}
function input(box,obj,key,type='number',max){
  const n=el('input');n.type=type;n.value=obj[key]??'';
  if(type==='checkbox')n.checked=!!obj[key];
  if(type==='number'){n.min=key==='temperature'?-100:0;n.step=key==='tbw'?'any':1;if(max)n.max=max;}
  n.oninput=()=>{obj[key]=type==='checkbox'?n.checked:type==='number'?(n.value===''?null:n.valueAsNumber):n.value;};
  box.append(el('label',t(key),n));return n;
}
async function speed(){
  const j={directory:'',kind:'seq_read',size_bytes:1073741824,runtime_sec:30,numjobs:1,confirm_write:false};
  const box=el('section',el('p',t('caps')),el('p',t('readnote')));main.append(box);
  input(box,j,'directory','text');
  const kind=select(['seq_read','seq_write','rand_read','rand_write'],j.kind);
  box.append(el('label',t('kind'),kind));
  input(box,j,'size_bytes','number',17179869184);input(box,j,'runtime_sec','number',120);input(box,j,'numjobs','number',4);
  const check=el('input');check.type='checkbox';
  const amount=el('p'),confirm=el('div',amount,el('label',t('confirm'),check));
  const run=button('run',async()=>{await api('speedtest',{...j,confirm_write:check.checked});location.reload();});
  box.append(confirm,run);
  function update(ev){
    if(ev?.target!==check)check.checked=false;
    j.kind=kind.value;confirm.hidden=!j.kind.endsWith('write');
    amount.textContent=t('estimated')+' '+bytes(j.size_bytes*j.numjobs)+' '+t('repeat');
    run.disabled=!confirm.hidden&&!check.checked;
  }
  box.oninput=update;update();
  const rows=await api('speedtests');
  main.append(el('section',el('h2',t('history')),table(['date','directory','kind','bs','size_bytes','numjobs','runtime_sec','MB/s','IOPS'],rows.map(r=>[stamp(r.ts),r.directory,t(r.kind),bytes(r.bs),bytes(r.size_bytes),r.numjobs,r.runtime_sec,fmt(r.bw_bytes_sec/1e6),fmt(r.iops)]))));
}
function language(v){localStorage.setItem('lang',v);document.cookie='lang='+v+'; Path=/; Max-Age=31536000; SameSite=Strict';location.reload();}
async function settings(info){
  const cfg=await api('settings'),box=el('section',el('h2',t('global')));main.append(box);
  for(const key of ['counter_sec','smart_sec','raw_days','process_days','wear','temperature'])input(box,cfg,key);
  const choice=select(['ja','en'],cfg.language);box.append(el('label',t('language'),choice));
  const g=grid();
  for(const d of await api('drives'))cfg.drives[d.serial]??={name:'',excluded:false};
  for(const [serial,d] of Object.entries(cfg.drives)){
    const panel=el('section',el('h2',serial));g.append(panel);
    input(panel,d,'name','text');input(panel,d,'tbw');input(panel,d,'excluded','checkbox');input(panel,d,'wear');input(panel,d,'temperature');
  }
  main.append(button('save',async()=>{cfg.language=choice.value;await api('settings',cfg);language(cfg.language);}),el('section',el('h2',t('db'),' · ',bytes(info.bytes)),fields(Object.entries(info.counts))));
}
async function start(){
  dict=await (await fetch('/assets/i18n.json')).json();
  if(!['en','ja'].includes(lang))lang='ja';
  document.documentElement.lang=lang;
  header.append(el('b','perennis'));
  for(const [url,k] of Object.entries(routes))if(url!='/drive')header.append(link(url,t(k)));
  const choice=select(['ja','en'],lang);choice.onchange=()=>language(choice.value);header.append(choice);
  main.append(el('h1',t(routes[location.pathname])));
  const info=await api('dbinfo');
  if(info.missing.length)main.append(el('p',t('missing'),' ',info.missing.join(', ')));
  await ({'/':home,'/drive':detail,'/settings':settings,'/processes':processes,'/speedtest':speed})[location.pathname](info);
}
start().catch(error);
