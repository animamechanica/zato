'use strict';
const $ = id => document.getElementById(id);
const icon = name => '<svg aria-hidden="true"><use href="#'+name+'"/></svg>';
const time = t => new Date(t).toLocaleTimeString(uiLocale);
const state = (text,tone='') => {
  const [variant,glyph]=({ok:['','check'],warn:['badge-warning','pulse'],bad:['badge-danger','stop']})[tone]||['badge-neutral',''];
  return '<span class="state ui-badge badge-pill '+variant+' '+tone+'">'+(glyph?icon(glyph):'')+esc(text)+'</span>';
};
const admin = '/admin/v1/';
const titles = {analytics:msg("Статистика"),overview:msg("Обзор шлюза"),map:msg("Карта маршрутов"),nodes:msg("Узлы"),groups:msg("Пулы ресурсов"),models:msg("Модели"),keys:msg("Ключи доступа"),requests:msg("Журнал запросов"),network:msg("Сеть")};
const states = {closed:msg("Вне расписания"),ready:msg("Готов"),cold:msg("Холодный"),unavailable:msg("Недоступен"),unknown:msg("Неизвестно"),draining:msg("Выводится")};
const rejectionLabels={outside_hours:msg("Вне расписания"),provider_pin:msg("Другой провайдер"),provider_policy:msg("Закрыт ключом"),not_ready:msg("Не готов"),group_capacity:msg("Пул занят"),node_capacity:msg("Узел занят"),
        capacity:msg("Нет мест"),parameter_value:msg("Лимит вне диапазона"),parameters:msg("Параметр не поддержан"),
        privacy_chain:msg("Ограничение приватности"),input_size:msg("Слишком большой запрос"),
  cooldown:msg("Узел на паузе после ошибки"),contract_blocked:msg("Узел заблокирован после неверного ответа"),
  probe_stale:msg("Проверка устарела"),probe_failed:msg("Проверка не прошла"),draining:states.draining,
  model_missing:msg("Модель отсутствует на узле"),not_approved_or_enabled:msg("Маршрут отключён"),
  headers_timeout:msg("Таймаут до заголовков"),headers_failed:msg("Нет заголовков ответа"),
  connect_failed:msg("Нет соединения"),connect_timeout:msg("Таймаут подключения"),body_timeout:msg("Таймаут чтения ответа"),
  upstream_read:msg("Обрыв при чтении ответа узла"),downstream_closed:msg("Клиент закрыл соединение"),
  missing_terminal:msg("Поток без финального события"),invalid_event:msg("Некорректное событие SSE"),
  stream_error:msg("Ошибка в потоке"),model_mismatch:msg("Узел ответил другой моделью"),
  invalid_response:msg("Приложение вернуло некорректный ответ."),response_size:msg("Ответ слишком большой"),
  config_changed:msg("Конфигурация изменилась"),availability_changed:msg("Узел стал недоступен"),
  gzip_decode:msg("Некорректный gzip"),br_decode:msg("Некорректный Brotli"),
  compression_error:msg("Ошибка сжатия ответа"),upload_timeout:msg("Таймаут загрузки запроса")};
const reasonText=id=>Object.hasOwn(rejectionLabels,id)?rejectionLabels[id]:id;
const short = k => k.length>18 ? k.slice(0,8)+'…'+k.slice(-6) : k;
const total = u => u.complete ? u.prompt_tokens + (u.completion_tokens??0) : null;
const keyName = k => snapshot.stand ? (k.id==='lab'?msg("Только lab"):msg("Все узлы")) : k.tenant+' · '+short(k.id);
const nodeLabel = id => {
  const name=snapshot.nodes.find(n=>n.id===id)?.name;
  return name&&name!==id?name+' · '+id:id;
};
const nodeState = n => state(states[n.state]||msg("Неизвестно"),n.state==='ready'?'ok':'warn');
const outcome = r => state(r.code ?? msg("Обрыв"),r.outcome==='ok'?'ok':r.code===200?'warn':'bad');
const textOperations = {
  'llm.chat':['Chat','/chat/completions'],
  'llm.responses':['Responses','/responses'],
  'text.embed':['Embeddings','/embeddings']
};
const isText = offer => Object.hasOwn(textOperations,offer.operation);
const isChat = offer => offer.operation==='llm.chat';
const generatesText = o => isChat(o)||o.operation==='llm.responses';
function tokenSummary(o){
  const {context,output}=o.token_hints||{};
  return [msg("Контекст")+' '+number(context),msg("Макс. ответ")+' '+number(output),
    o.peer_output_limit?msg("Лимит другого ZATO")+' '+number(o.peer_output_limit):''].filter(Boolean).join(' · ');
}
function allowedBy(policy,model,o){
  return policy.models.includes(model.id)&&policy.operations.includes(o.operation)&&policy.providers.includes(o.provider)&&
    (!(policy.private_only||o.requires_private)||(!o.external&&o.processing_chain_private));
}
function tokenAdvice(offers,key,model){
  const visible=offers.filter(o=>generatesText(o)&&(!key||allowedBy(key.policy,model,o)));
  const lines=visible.map(o=>tokenSummary(o));
  const rows=new Set(lines).size===1?[lines[0]]:visible.map((o,i)=>nodeLabel(o.node)+' · '+lines[i]);
  if(key?.limits?.output)rows.push(msg("Лимит клиента")+' '+number(key.limits.output));
  return rows.join('\n');
}
const chatModels = () => snapshot.models.filter(m=>m.offers.some(isChat));
// Literal names, including aliases with slashes, take precedence on the gateway.
function routesFor(op) {
  const routes=new Map();
  for(const model of snapshot.models){
    const offers=model.offers.filter(o=>!op||op===o.operation);
    if(!offers.length)continue;
    for(const id of [...model.aliases,model.id])routes.set(id,{model,offers});
    if(snapshot.stand)continue;
    for(const [id,provider] of Object.entries(model.pinned||{})){
      const pinned=offers.filter(o=>o.provider===provider);
      if(pinned.length)routes.set(id,{model,offers:pinned,provider});
    }
  }
  return routes;
}
const chatKeys = () => snapshot.keys.filter(k=>!k.policy.gateway&&k.policy.operations.includes('llm.chat'));
const keyCount = () => snapshot.keys.length+(snapshot.more_keys?'+':'');
const operatorSession='zato.operator';
const operatorPattern=/^op_[a-f0-9]{32}\.[a-f0-9]{64}$/;
const rememberedSession='zato.console.session';
const sessionPattern=/^zs_[a-f0-9]{32}\.[a-f0-9]{64}$/;
function remembered(){
  try {
    const saved=JSON.parse(localStorage.getItem(rememberedSession));
    if(sessionPattern.test(saved?.session)&&Number.isSafeInteger(saved.expires_at)
      &&saved.expires_at*1000>Date.now())return saved;
    if(saved)localStorage.removeItem(rememberedSession);
  }catch{} // Storage may be disabled.
  return null;
}
function readSession() {
  try {
    const key=sessionStorage.getItem(operatorSession);
    if(operatorPattern.test(key))return key;
    if(key!==null)sessionStorage.removeItem(operatorSession);
  }catch{} // Storage may be disabled. Manual sign-in still works.
  return remembered()?.session||'';
}
let snapshot, token=readSession(), refreshing=false, page='overview', generation=0, planSequence=0;
window.addEventListener('storage',e=>{
  if((e.key===rememberedSession||e.key===null)&&sessionPattern.test(token)&&remembered()?.session!==token)
    showLogin('');
});
let query='', filter='', selectedModel='', selectedKey='', lastLimit;

const utilities=document.querySelector('.utilities');
const compact=matchMedia('(max-width:1023px)');
function placeTools() {
  const target=snapshot?document.querySelector(compact.matches?'.sidebar-brand':'.app-sidebar'):$('main');
  if(utilities.parentNode!==target)target[snapshot?'append':'prepend'](utilities);
}
compact.addEventListener('change',placeTools);
function revealTab(tab){
  if(!tab||!compact.matches)return;
  const nav=tab.closest('nav'), rect=tab.getBoundingClientRect();
  nav.scrollLeft+=rect.left-nav.getBoundingClientRect().left+(rect.width-nav.clientWidth)/2;
}
// WebKit can fire window.resize before the sidebar switches to a horizontal strip.
new ResizeObserver(()=>revealTab(document.querySelector('nav [aria-current]'))).observe(document.querySelector('nav'));

async function api(url, body, revision) {
  const sentToken=token;
  const headers={'X-Zato-Console':'1'};
  if(revision!==undefined) headers['If-Match']='"'+revision+'"';
  if(token) headers.Authorization='Bearer '+token;
  if(body) headers['Content-Type']='application/json';
  const response=await fetch(url,{headers,method:body?'POST':'GET',
    body:body?JSON.stringify(body):undefined, cache:'no-store', credentials:'omit',
    signal:AbortSignal.timeout(url.endsWith("/key")||url===admin+"tailnet"?15000:url===admin+"connect"?135000:url===admin+"discovery"?(body.action==="prepare"?135000:9500):url===admin+"check-model"?35000:6000), redirect:'error'});
  if(response.status===401 && token===sentToken)logout(sessionPattern.test(token)
    ?msg("Сессия завершена. Войдите снова."):token?msg("Ключ оператора недействителен."):'');
  if(!response.ok){
    const failure=new Error(String(response.status));
    if(url===admin+'connect'||url===admin+'groups'||url===admin+'route-preview'||url.endsWith('/key'))failure.code=(await response.json().catch(()=>null))?.error?.code;
    throw failure;
  }
  return response.json();
}

function connection(message,tone='') {
  $('connection').textContent=message;
  $('connection').className=tone;
}
function notice(message='') {
  $('error').textContent=message;
  $('error').hidden=!message;
}
async function revokeSession(session){
  try{
    const response=await fetch(admin+'console/logout',{method:'POST',keepalive:true,
      headers:{'X-Zato-Console':'1',Authorization:'Bearer '+session},
      credentials:'omit',cache:'no-store',redirect:'error',signal:AbortSignal.timeout(6000)});
    return response.ok||response.status===401;
  }catch{return false}
}
async function rememberLogin(){
  const key=token;
  if(!operatorPattern.test(key))return false;
  let saved;
  try{
    saved=await api(admin+'console/session',{});
    if(!sessionPattern.test(saved.session)||!Number.isSafeInteger(saved.expires_at))return false;
    if(token!==key){revokeSession(saved.session);return false}
    localStorage.setItem(rememberedSession,JSON.stringify({session:saved.session,expires_at:saved.expires_at}));
  }catch{
    if(sessionPattern.test(saved?.session))revokeSession(saved.session);
    return false;
  }
  token=saved.session;
  try{sessionStorage.removeItem(operatorSession)}catch{}
  return true;
}
async function logout(message='') {
  const current=token;
  try {sessionStorage.removeItem(operatorSession)}catch{}
  if(sessionPattern.test(current)&&remembered()?.session===current){
    try {localStorage.removeItem(rememberedSession)}catch{}
  }
  showLogin(message);
  if(!message&&sessionPattern.test(current)&&!await revokeSession(current)&&!token)
    loginError(msg("Вход удалён в браузере. Шлюз не подтвердил выход."));
}
function showLogin(message) {
  token=''; snapshot=null; generation++;
  document.body.classList.add('locked');
  placeTools();
  selectedKey=selectedModel=filter=query='';
  resetAnalytics();
  mapFocus=null;
  mapMode='access';
  lastLimit=undefined;
  closePanel(false);
  $('view').replaceChildren(); $('detail').replaceChildren();
  $('environment').textContent=$('updated').textContent=$('revision').textContent='';
  document.querySelector('.config').hidden=$('logout').hidden=$('workspace').hidden=true;
  $('login').hidden=false;
  $('token').value='';
  $('remember').checked=false;
  connection(msg("Вход"));
  notice();
  $('toast').hidden=true;
  loginError(message);
  setVisibility(false);
  $('token').focus();
}

async function refresh(force=false) {
  if(refreshing&&!force) return;
  if(refreshing) generation++;
  refreshing=true;
  const version=generation;
  $('refresh').disabled=true;
  try {
    const next=await api(admin+'console');
    if(version!==generation) return;
    if(!snapshot&&operatorPattern.test(token)&&!next.stand){
      try {sessionStorage.setItem(operatorSession,token)}catch{}
    }
    const changed=!snapshot||JSON.stringify(next)!==JSON.stringify(snapshot);
    snapshot=next;
    if(changed)indexNodes(next);
    document.body.classList.remove('locked');
    placeTools();
    connection(msg("В сети"),'ok');
    $('environment').textContent=next.stand?msg("Локальный стенд"):'Admin API';
    $('environment').title=next.stand?msg("Тестовый шлюз работает локально. Ответы моделей имитируются."):'';
    $('updated').textContent=msg("Обновлено в")+" "+time(Date.now());
    $('revision').innerHTML=icon('settings')+msg("Конфигурация")+"<small>r"+Number(next.config.revision)+' · '+esc(next.config.digest.slice(0,8))+'</small>';
    document.querySelector('.config').hidden=$('workspace').hidden=false;
    $('logout').hidden=!!next.stand;
    $('login').hidden=true;
    $('test').disabled=!chatKeys().length||!chatModels().length;
    notice();
    if(page==='analytics'&&$('report')&&!next.stand){
      if(force||!$('report').hasAttribute('aria-busy'))renderAnalytics();
    }else if(force||changed)render();
  } catch(e) {
    if(version!==generation) return;
    if(!snapshot)return showLogin(msg("Шлюз не отвечает. Обновите страницу для повторного входа."));
    connection(msg("Нет связи"),'bad');
    $('test').disabled=true;
    notice(msg("Не удалось обновить данные шлюза. Повторите подключение."));
  } finally {
    if(version===generation || !snapshot){
      refreshing=false;
      $('refresh').disabled=false;
    }
  }
}

function titleLink(section) {
  const label=section==='requests'?msg("Показать все"):msg("Управление узлами");
  return '<div class="sectionHead"><h2>'+(section==='requests'?msg("Последние запросы"):msg("Узлы"))+
    '</h2><a href="#'+section+'">'+label+icon('next')+'</a></div>';
}
function summary() {
  const ready=snapshot.nodes.filter(n=>n.state==='ready').length;
  const data=[
    ['nodes',msg("Узлы в сети"),ready+'<small>/ '+snapshot.nodes.length+'</small>'],
    ['models',msg("Модели"),snapshot.models.length],
    ['keys',msg("Ключи"),keyCount()],
    ['requests',msg("В работе"),snapshot.nodes.reduce((sum,n)=>sum+n.inflight,0)]
  ];
  return '<div class="stats">'+data.map(([section,title,n])=>
    '<a class="stat" href="#'+section+'"><span class="metric-label">'+title+'</span><strong>'+n+'</strong></a>'
  ).join('')+'</div>';
}

const columns={
  nodes:[msg("Узел"),msg("Модели"),msg("Статус"),msg("Пул"),msg("В работе")],
  groups:[msg("Пул"),msg("Узлы"),msg("В работе"),msg("Резерв")],
  models:[msg("Модель"),msg("Псевдонимы"),msg("Ревизия"),msg("Узлы")],
  keys:[msg("Клиент и ключ"),msg("Провайдеры"),msg("Модели"),msg("Лимит"),msg("Истекает")],
  requests:[msg("Время"),msg("Модель"),msg("Узел"),msg("Задержка"),msg("Токены"),msg("Статус")]
};
const narrow={nodes:[0,2,4],groups:[0,2],models:[0,1,3],keys:[0,1,2,3,4],requests:[0,1,5]};
const sharedPools=new Set(),modelCounts=new Map();
function indexNodes({nodes,models}){
  sharedPools.clear();
  modelCounts.clear();
  const seen=new Set();
  for(const n of nodes){
    if(n.reserve_for||n.fixed_reserve||seen.has(n.capacity_group))sharedPools.add(n.capacity_group);
    seen.add(n.capacity_group);
  }
  for(const m of models){
    for(const node of new Set(m.offers.map(o=>o.node)))modelCounts.set(node,(modelCounts.get(node)||0)+1);
  }
}
const hasPool=n=>sharedPools.has(n.capacity_group);
const appLabel=value=>!value||value==='unknown'?msg("Неизвестно"):value;
const requestTenant=r=>r.tenant||(r.key_id&&snapshot.keys.find(k=>k.id===r.key_id)?.tenant);
const requestIdentity=r=>[r.app,appLabel(r.app),requestTenant(r),r.key_id,r.key_id&&short(r.key_id)];
function requestMeta(r){
  const tenant=requestTenant(r),id=short(r.key_id||'');
  const label=tenant?esc(id).replace(/^(.+)…/,'<span class="keyPrefix">$1</span>…'):esc(id);
  const key=[tenant&&esc(tenant),label&&'<span class="requestKeyId">'+label+'</span>'].filter(Boolean).join(' · ');
  return '<small class="requestMeta"><span>'+esc(appLabel(r.app))+'</span>'+
    (key?'<span class="requestKey" title="'+esc(msg("Ключ")+' · '+(r.key_id||tenant))+'">'+
      icon('key')+'<span>'+key+'</span></span>':'')+'</small>';
}
function keyExpiry(expires){
  if(!expires)return msg("Бессрочно");
  const date=new Date(expires*1000);
  return esc(date.toLocaleDateString(uiLocale))+'<small>'+esc(date.toLocaleTimeString(uiLocale))+'</small>';
}
function cells(section,item) {
  switch(section) {
    case 'groups': {
      const members=snapshot.nodes.filter(n=>n.capacity_group===item.id);
      const active=members.reduce((total,n)=>total+n.inflight,0);
      return ['<strong>'+esc(item.id)+'</strong><small>'+msg("Узлы")+' · '+members.length+'</small>',
        listPreview(members.map(n=>n.name||n.id)),active+' / '+item.limit,code(item.reserve_for||'—')];
    }
    case 'nodes': return ['<span class="row">'+icon('server')+'<strong>'+esc(item.name||item.id)+'</strong></span>'+
      (item.name&&item.name!==item.id?'<small>'+esc(item.id)+'</small>':'')+
      (item.external?'<small>'+msg("Внешний")+'</small>':''),
      modelCounts.get(item.id)||0,
      nodeState(item)+(item.discovery?.error?"<small>"+msg("Ошибка сверки")+"</small>":item.discovery?.changes?"<small>"+msg("Изменений ·")+" "+item.discovery.changes+'</small>':item.discovery?.updated?"<small>"+msg("Модель обновлена")+"</small>":''),
      hasPool(item)?code(item.capacity_group):'—',
      item.inflight+(item.max_inflight?' / '+item.max_inflight:'')];
    case 'models': return [code(item.id),item.aliases.map(code).join('<br>')||'—',
      '<code title="'+esc(item.revision)+'">'+esc(short(item.revision))+'</code>',new Set(item.offers.map(o=>o.node)).size];
    case 'keys': return ['<strong>'+esc(snapshot.stand?keyName(item):item.tenant)+'</strong><small>'+esc(short(item.id))+(item.policy.gateway?' · ZATO':'')+'</small>',
      item.policy.providers.length>2?listPreview(item.policy.providers):item.policy.providers.map(code).join(', '),
      '<span class="wide">'+listPreview(item.policy.models)+'</span><span class="modelCount">'+item.policy.models.length+'</span>',
      item.policy.max_inflight,keyExpiry(item.expires)];
    case 'requests': return [code(time(item.at)),code(item.model)+requestMeta(item),code(item.node),
      code(elapsed(item.ms))+(Number.isFinite(item.gateway_ms)?'<small>ZATO · '+ms(item.gateway_ms)+'</small>':''),
      code(total(item.usage)),outcome(item)];
  }
}

let scanning=false;
async function scanAll(){
  if(scanning||!snapshot||snapshot.stand)return;
  const revision=snapshot.config.revision;
  const operator=token;
  const nodes=snapshot.nodes.filter(n=>n.discovery);
  const failed=[];
  const button=$('refreshModels'),progress=button.querySelector('output');
  const focused=document.activeElement===button;
  scanning=true;
  button.disabled=true;
  progress.hidden=false;
  document.querySelectorAll('.scanNode').forEach(b=>b.disabled=true);
  try{
    // One provider at a time. The gateway serializes catalog changes.
    for(const [index,node] of nodes.entries()){
      if(!snapshot||operator!==token)return;
      progress.textContent=(index+1)+' / '+nodes.length;
      try{
        const {summary}=await api(admin+'discovery',{node:node.id,action:'scan'},revision);
        if(summary.error)failed.push(node.id);
      }catch{failed.push(node.id)}
    }
  }finally{
    scanning=false;
    progress.hidden=true;
    button.disabled=false;
    document.querySelectorAll('.scanNode').forEach(b=>b.disabled=false);
  }
  if(!snapshot||operator!==token)return;
  await refresh(true);
  if(!snapshot||operator!==token)return;
  if(focused&&!button.hidden&&document.activeElement===document.body)button.focus({preventScroll:true});
  toast(msg("Обновлено узлов ·")+" "+(nodes.length-failed.length)+' / '+nodes.length+
    (failed.length?" "+msg("· Ошибка сверки ·")+" "+failed.join(', '):''));
}
function table(section,limit) {
  let records=snapshot[section].map((item,i)=>({item,i}));
  if(section==='requests' && page==='requests'){
    records=records.filter(({item:r})=>(!filter||r.node===filter||r.rejected?.some(([,id])=>id===filter)) &&
      [r.id,r.trace_id,r.model,r.resolved,r.node,r.code,r.outcome,r.failure,reasonText(r.failure),...(r.rejected||[]).flatMap(([reason,node])=>[node,reason,reasonText(reason)]),...requestIdentity(r)].join(' ').toLowerCase().includes(query.toLowerCase()));
  }
  if(!records.length) {
    const text=section==='requests' ? (snapshot.requests.length?msg("Совпадений нет"):
      msg("Здесь появятся завершённые запросы с момента запуска шлюза.")) :
      section==='keys'?msg("Действующих ключей пока нет."):msg("Нет опубликованных данных.");
    return '<div class="empty sheet">'+icon('list')+'<p>'+text+'</p></div>';
  }
  const css=i=>section==='nodes'&&i===3&&!sharedPools.size?' hidden':narrow[section].includes(i)?'':' class="wide"';
  const header=columns[section].map((label,i)=>'<th'+css(i)+'>'+label+'</th>').join('');
  const body=records.slice(0,limit).map(({item,i})=>{
    const row=cells(section,item).map((cell,index)=>'<td'+css(index)+'>'+cell+'</td>').join('');
    const label=msg("Обновить модели ·")+" "+esc(item.id);
    const scan=section==='nodes'&&page==='nodes'&&!snapshot.stand&&item.discovery?
      '<button class="scanNode ui-button ghost icon" title="'+label+'" aria-label="'+label+'"'+(scanning?' disabled':'')+'>'+icon('reload')+'</button>':'';
    return '<tr data-section="'+section+'" data-index="'+i+'">'+row+
      '<td><div class="rowActions">'+scan+"<button class=\"more\" aria-controls=\"panel\" aria-label=\""+msg("Подробнее ·")+" "+esc(item.id)+'">'+icon('next')+'</button></div></td></tr>';
  }).join('');
  const caption=section==='keys'&&snapshot.more_keys?'<caption>'+msg("Последние 100 активных ключей")+'</caption>':'';
  return '<div class="sheet registryTable"><table class="'+section+'">'+caption+'<thead><tr>'+header+'<th aria-label="'+msg("Подробности")+'"></th></tr></thead><tbody>'+body+'</tbody></table></div>';
}

function options(items,selected) {
  return items.map(([id,label])=>'<option value="'+esc(id)+'"'+(id===selected?' selected':'')+'>'+esc(label)+'</option>').join('');
}
// Reloading the catalog can replace the opener while the panel is open.
// Each action label includes the item ID, so a reordered row is still safe.
let opener, returnY;
function focusedRowAction() {
  return document.activeElement.closest('tr[data-section] button')?.getAttribute('aria-label');
}
function restoreRowAction(label) {
  const active=document.activeElement;
  if(!label||!$('panel').hidden||(active!==document.body&&!$('panel').contains(active)))return;
  const buttons=$('view').querySelectorAll('tr[data-section] button');
  [...buttons].find(b=>b.getAttribute('aria-label')===label)?.focus({preventScroll:true});
}
function render() {
  if(!snapshot)return;
  $('statsLink').hidden=!!snapshot.stand;
  $('networkLink').hidden=!!snapshot.stand;
  if(snapshot.stand&&['analytics','network'].includes(page))page='overview';
  $('poolNav').hidden=page!=='groups'&&!sharedPools.size;
  $('poolLink').hidden=page!=='nodes'||!$('poolNav').hidden||!snapshot.nodes.length;
  configureActions();
  document.querySelectorAll('nav a').forEach(el=>{
    el.classList.toggle('nav-active',el.hash==='#'+page);
    if(el.hash==='#'+page){
      if(!el.hasAttribute('aria-current'))revealTab(el);
      el.setAttribute('aria-current','page');
    }
    else el.removeAttribute('aria-current');
  });
  $('pageTitle').textContent=titles[page];
  document.title='ZATO · '+titles[page];
  if(page==='analytics') return renderAnalytics();
  if(page==='network') return renderNetwork();
  if(page==='map') return renderMap();
  const focused=focusedRowAction();
  if(page==='overview') {
    const registry=(section,n)=>'<section class="registry">'+titleLink(section)+table(section,n)+'</section>';
    $('view').innerHTML=summary()+registry('nodes')+registry('requests',6);
  } else if(page==='requests'){
    if(!$('search')){
      $('view').innerHTML='<section class="registry"><div class="filter"><label>'+icon('find')+
        "<input class=\"ui-control\" type=\"search\" id=\"search\" aria-label=\""+msg("Поиск по запросам")+"\" placeholder=\""+msg("Клиент, ключ, приложение, модель, ID или статус")+"\"></label>"+
        "<select class=\"ui-control\" id=\"filter\" aria-label=\""+msg("Фильтр по узлу")+"\"></select></div><section id=\"activeRequests\" hidden></section><div id=\"results\"></div></section>";
      $('search').value=query;
      $('search').oninput=e=>{query=e.target.value.trim();render()};
      $('filter').onchange=e=>{filter=e.target.value;render()};
    }
    const ids=new Set([...snapshot.nodes.map(n=>n.id),...snapshot.requests.map(r=>r.node).filter(Boolean)]);
    if(!ids.has(filter))filter='';
    $('filter').innerHTML=options([['',msg("Все узлы")],...Array.from(ids,id=>[id,nodeLabel(id)])],filter);
    $('results').innerHTML=table('requests');
    const live=$('activeRequests');
    if(live.calls)renderActive(live,live.calls,token);
    else refreshActive();
  } else $('view').innerHTML=(page==='groups'?'<p class="poolHelp">'+
    msg("Объедините узлы на одном CPU или GPU, чтобы ограничить число одновременных запросов к ним.")+'</p>':'')+table(page);
  restoreRowAction(focused);
}

// Reveal explicit changes of context, never a polling or filtering update.
function revealContent(element) {
  if(matchMedia('(prefers-reduced-motion: reduce)').matches)return;
  element.animate([{opacity:.35,transform:'translateY(4px)'},{opacity:1,transform:'none'}],
    {duration:140,easing:'cubic-bezier(.2,0,0,1)'});
}
let panelVersion=0;
function show(title,html,glyph='list',inspect=false) {
  const panel=$('panel');
  $('toast').hidden=true;
  panelVersion++;
  const opening=panel.hidden||panel.inert;
  const previous=document.activeElement;
  panel.classList.toggle('inspect',inspect);
  if(opening){
    if(!history.state?.zatoPanel)history.pushState({zatoPanel:true},'');
    panel.inert=false;
    panel.hidden=false;
  }else panel.dispatchEvent(new Event('close'));
  if(opening||$('workspace').contains(previous)){
    opener?.removeAttribute('aria-expanded');
    opener=previous;
    returnY=scrollY;
    if(opener.matches('.more'))opener.setAttribute('aria-expanded','true');
  }
  const dismiss=$('dismiss');
  dismiss.classList.toggle('square',inspect);
  dismiss.innerHTML=icon(inspect?'close':'arrow');
  if(inspect){
    dismiss.title=msg("Закрыть");
    dismiss.setAttribute('aria-label',dismiss.title);
    panel.querySelector('.dialogHead').append(dismiss);
  }else{
    dismiss.removeAttribute('title');
    dismiss.removeAttribute('aria-label');
    dismiss.append(titles[page]);
    panel.prepend(dismiss);
  }
  planSequence++;
  $('formIcon').innerHTML=icon(glyph);
  $('panelTitle').textContent=title;
  $('detail').innerHTML=html;
  $('detail').querySelectorAll('input:not([type=checkbox],[type=file]),textarea,select').forEach(el=>el.classList.add('ui-control'));
  $('detail').querySelectorAll('.primary,.secondary,.danger').forEach(el=>el.classList.add('ui-button'));
  $('detail').scrollTop=$('panelTitle').scrollTop=0;
  if(!$('workspace').getClientRects().length)window.scrollTo(0,0);
  const first=$('detail').querySelector('[autofocus]');
  (first||$('panelTitle')).focus({preventScroll:true});
  if(!opening)revealContent($('detail'));
}
function detailRows(fields){
  return fields.map(([name,value])=>{
    const list=Array.isArray(value);
    const body=list?value.map(code).join('')||'—':esc(value);
    return '<div'+(list?' class="detailList"':'')+'><dt>'+esc(name)+'</dt><dd>'+body+'</dd></div>';
  }).join('');
}
function details(label,fields) {
  show(label,'<dl>'+detailRows(fields)+'</dl>','list',true);
}
function inspect(section,v) {
  if(section==='groups')return snapshot.stand
    ?details(v.id,[[msg("Лимит"),v.limit],[msg("Узлы"),snapshot.nodes.filter(n=>n.capacity_group===v.id).map(n=>n.id)]])
    :editGroup(v);
  if(section==='nodes'){
    const models=snapshot.models.filter(m=>m.offers.some(o=>o.node===v.id));
    const probe=c=>[({timeout:msg("Таймаут"),connect:msg("Нет соединения"),transport:msg("Ошибка сети")})[c.result]||c.result,
      ms(c.ms),msg("{n} с назад").replace('{n}',number(c.age))].join(' · ');
    details(nodeLabel(v.id),[[msg("Тип узла"),v.kind==="zato"?"ZATO":"OpenAI Compatible"],
      ...(v.provider!==v.id?[[msg("Провайдер"),v.provider]]:[]),
      [msg("Обработка"),v.external?msg("Внешняя"):msg("Частная")],[msg("Статус"),states[v.state]],
      ...(v.state==='closed'?[[msg("Ближайшее открытие"),v.next_open?new Date(v.next_open*1000).toLocaleString(uiLocale,{timeZoneName:'short'}):msg("Срок истёк")]]:[]),
      ...(v.unavailable_reason?[[msg("Причина"),reasonText(v.unavailable_reason)+
        (v.cooldown_secs>0?' · '+number(v.cooldown_secs)+' '+msg('с'):'')]]:[]),
      [msg("Проверка"),v.check?probe(v.check):msg("Нет данных")],
      ...(v.last_error?[[msg("Последний сбой проверки"),probe(v.last_error)]]:[]),
      [msg("В работе"),v.inflight],...(v.max_inflight?[[msg("Лимит узла"),v.max_inflight]]:[])]);
    const list=$('detail').querySelector('dl');
    if(hasPool(v))list.insertAdjacentHTML('beforeend','<div><dt>'+msg("Пул ресурсов")+'</dt><dd>'+
      (snapshot.stand?code(v.capacity_group):'<button type="button" id="nodeGroup">'+code(v.capacity_group)+icon('next')+'</button>')+
      '</dd></div>');
    if($('nodeGroup'))$('nodeGroup').onclick=()=>editGroup(snapshot.groups.find(g=>g.id===v.capacity_group));
    list.insertAdjacentHTML('beforeend','<div class="detailList nodeModels"><dt>'+msg("Модели")+'</dt><dd></dd></div>');
    nodeModels(v,models,list.querySelector('.nodeModels'));
  }else if(section==='models'){
    const pinned=Object.keys(v.pinned||{});
    details(v.id,[[msg("Ревизия"),v.revision],[msg("Псевдонимы"),v.aliases],
      ...(pinned.length?[[msg("С провайдером"),pinned]]:[]),
      ...(v.output_fingerprint?[[msg("Отпечаток"),v.output_fingerprint]]:[]),
      ...v.offers.map(o=>[o.node+(o.external?" "+msg("· внешний"):''),!isText(o)?(isApp(o)?appTypes[o.operation].label+' · '+o.profile:o.operation):
        textOperations[o.operation][0]+' · '+(o.dimensions?o.dimensions+'D · '+o.features.join(', '):
          o.features.includes('sse')?msg("JSON и SSE"):'JSON')+
          (o.operation==='llm.chat'?chatFileTypes(o.features).map(t=>' · '+t.label).join(''):'')+
          (generatesText(o)?' · '+tokenSummary(o):'')])]);
  }else if(section==='keys'){
    const p=v.policy;
    const routes=snapshot.models.flatMap(m=>m.offers.filter(o=>generatesText(o)&&allowedBy(p,m,o))
      .map(o=>[m.aliases[0]||m.id,nodeLabel(o.node),textOperations[o.operation][0],tokenSummary(o)].join(' · ')));
    details(keyName(v),[['ID',[v.id]],...(p.gateway?[[msg('Тип узла'),'ZATO']]:[]),[msg("Клиент"),v.tenant],
      [msg("Истекает"),v.expires?new Date(v.expires*1000).toLocaleString(uiLocale,{timeZoneName:'short'}):msg("Бессрочно")],[msg("Модели"),p.models],
      [msg("Провайдеры"),p.providers.join(', ')],[msg("Операции"),p.operations.length>2?p.operations:p.operations.join(', ')],
      [msg("Частная сеть"),p.private_only?msg("Обязательна"):msg("По выбору")],[msg("Параллельных"),p.max_inflight],
      ...(routes.length?[[msg("Лимит клиента"),v.limits?.output?number(v.limits.output)+' '+msg("ток."):msg("Нет")]]:[]),
      [msg("Резервный узел"),p.allow_fallbacks?msg("Разрешён"):msg("Запрещён")]]);
    if(routes.length)$('detail').insertAdjacentHTML('beforeend','<details class="tokenNotes"><summary>'+
      msg("Токены по моделям")+'</summary>'+routes.map(r=>'<p class="help">'+esc(r)+'</p>').join('')+'</details>');
  }else{
    const handshake=v.code===101?" "+msg("· подключение"):'';
    details(msg("Запрос ·")+" "+time(v.at),[['ID',v.id],...(v.trace_id&&v.trace_id!==v.id?[[msg("Сквозной ID"),v.trace_id]]:[]),[msg("Клиент"),v.tenant],[msg("Приложение"),appLabel(v.app)],
      [msg("ID ключа"),v.key_id],[msg("Операция"),v.operation],[msg("Модель"),v.model],[msg("Версия"),v.resolved],
      [msg("Узел"),v.node],['HTTP',v.code],[msg("Результат"),v.outcome],[msg("Попыток"),v.attempts],
      [msg("Общее время"),elapsed(v.ms)],[msg("Обработка в ZATO")+handshake,ms(v.gateway_ms)],
      ...(v.gateway_ttft_ms!=null?[[msg("ZATO до первого токена"),ms(v.gateway_ttft_ms)]]:[]),
      ...(v.sse_events>0?[[msg("ZATO при передаче SSE"),ms(v.gateway_stream_ms)],
        [msg("События SSE"),number(v.sse_events)],
        [msg("ZATO на 1000 событий"),ms(1000*v.gateway_stream_ms/v.sse_events)]]:[]),
      [msg("Ожидание узла с сетью")+handshake,ms(v.upstream_ms)],
      [msg("Заголовки"),ms(v.headers_ms)],[msg("Первый байт"),ms(v.ttfb_ms)],
      [msg("Первый токен SSE"),ms(v.ttft_ms)],[msg("Входные токены"),v.usage.prompt_tokens],
      [msg("Из кеша"),v.usage.input_cache_read],[msg("Запись в кеш"),v.usage.input_cache_write],
      [msg("Выходные токены"),v.usage.completion_tokens],[msg("Рассуждение"),v.usage.output_reasoning],
      ...(v.cost?.estimated_usd!=null?[[msg("Расходы"),usd(v.cost.estimated_usd)+' · '+
        ({manual:msg("Мой тариф"),catalog:msg("Тариф сервера"),usage:msg("Ответ сервера")})[v.cost.source]]]:[]),
      ...(v.cost?.cloud_usd!=null?[[msg("В облаке"),usd(v.cost.cloud_usd)],[msg("Экономия"),usd(v.cost.savings_usd)]]:[]),
      ...(v.output_limit ? [[msg("Лимит ответа"), v.output_limit+" "+msg("ток.")],
        ...(v.output_limit_exceeded ? [[msg("Нарушение"),msg("Узел превысил лимит на")+" "+(v.usage.completion_tokens-v.output_limit)+" "+msg("ток.")]] : [])] : []),
      [msg("Источник"),v.usage_source],[msg("Конфигурация"),'r'+v.revision]]);
    $('detail').insertAdjacentHTML('afterbegin',requestDiagnostics(v));
    if(v.usage.service)$('detail').insertAdjacentHTML('beforeend',metricDetails(msg("Метрики приложения"),v.usage.service,serviceMetrics));
    if(v.usage.gufo)$('detail').insertAdjacentHTML('beforeend',metricDetails(msg("Метрики Gufo"),v.usage.gufo));
  }
  if(!snapshot.stand){
    detailActions(section,v);
    if(['keys','models','nodes'].includes(section)&&page!=='map')mapShortcut(section,v);
    if(section==='nodes'||section==='keys')analyticsAction(section,v);
  }
}

function navigate() {
  $('toast').hidden=true;
  const hash=location.hash.slice(1);
  if(page==='map'&&hash!=='map')mapFocus=null;
  page=Object.hasOwn(titles,hash)?hash:'overview';
  closePanel(false);
  render();
  window.scrollTo(0,0);
  if(snapshot)revealContent($('workspace'));
}
$('refreshModels').onclick=scanAll;
$('view').onclick=e=>{
  const tr=e.target.closest('tr[data-section]');
  if(!tr)return;
  const action=e.target.closest('.scanNode')||tr.querySelector('.more');
  if(action.getAttribute('aria-expanded')==='true')return closePanel();
  action.focus({preventScroll:true});
  const item=snapshot[tr.dataset.section][Number(tr.dataset.index)];
  if(e.target.closest('.scanNode'))inventory(item,'scan');
  else inspect(tr.dataset.section,item);
};
$('revision').onclick=()=>{
  const fields=[[msg("Ревизия"),'r'+snapshot.config.revision],['SHA-256',snapshot.config.digest]];
  const saved=remembered();
  if(saved?.session===token)fields.push([msg("Вход сохранён до"),new Date(saved.expires_at*1000).toLocaleString(uiLocale)]);
  details(msg("Конфигурация"),fields);
  if(snapshot.stand)return;
  detailActions('config',snapshot.config);
  if(!operatorPattern.test(token))return;
  const button=document.createElement('button');
  button.className='ui-button secondary';
  button.id='rememberHere';
  button.innerHTML=icon('lock')+msg("Запомнить вход на 30 дней");
  button.onclick=async()=>{
    button.disabled=true;
    const ok=await rememberLogin();
    if(!button.isConnected||!snapshot)return;
    if(ok&&!$('panel').hidden)$('revision').onclick();
    else if(!ok){
      button.disabled=false;
      toast(msg("Не удалось сохранить вход. Он действует только в этой вкладке."));
    }
  };
  $('detail').append(button);
};
$('refresh').onclick=()=>refresh(true);
$('logout').onclick=()=>logout();
$('theme').onclick=()=>{
  const root=document.documentElement;
  root.classList.add('swapping');
  if(root.dataset.tone)delete root.dataset.tone;
  else root.dataset.tone='ink';
  $('theme').setAttribute('aria-label',root.dataset.tone?msg("Светлая тема"):msg("Тёмная тема"));
  void root.offsetWidth;
  requestAnimationFrame(()=>root.classList.remove('swapping'));
};
async function closePanel(restore=true){
  const panel=$('panel');
  if(panel.hidden||(restore&&panel.inert))return;
  const version=++panelVersion;
  planSequence++;
  const split=$('workspace').getClientRects().length>0;
  panel.dispatchEvent(new Event('close'));
  opener?.removeAttribute('aria-expanded');
  // Never retain an issued key for the exit, or delay logout/navigation.
  if(restore&&!$('secret')){
    panel.inert=true;
    const exit=panel.getAnimations();
    if(exit.length)await Promise.allSettled(exit.map(a=>a.finished));
    if(version!==panelVersion)return;
  }
  if(restore&&history.state?.zatoPanel)history.back();
  panel.hidden=true;
  panel.inert=false;
  $('detail').replaceChildren();
  $('panelTitle').textContent='';
  if(restore){
    if(opener?.isConnected)opener.focus({preventScroll:true});
    else restoreRowAction(opener?.getAttribute('aria-label'));
    if(!split){
      window.scrollTo(0,returnY);
      revealContent($('workspace'));
    }
  }
  opener=undefined;
}
$('dismiss').onclick=()=>closePanel();
window.addEventListener('keydown',e=>{
  if(e.key==='Escape'&&!e.defaultPrevented&&!e.isComposing&&!$('dismiss').disabled)closePanel();
});
window.addEventListener('popstate',()=>{
  if($('panel').hidden||history.state?.zatoPanel)return;
  if($('dismiss').disabled)history.pushState({zatoPanel:true},'');
  else closePanel();
});
document.addEventListener('click',e=>{
  // Safari doesn't focus buttons on pointer activation.
  const button=e.target.closest('#workspace button,#revision');
  if(button&&!button.disabled)button.focus({preventScroll:true});
  if($('dismiss').disabled&&button===$('revision')){
    e.stopPropagation();
    return;
  }
  if(!e.target.closest('nav'))return;
  const link=e.target.closest('a');
  if(!link||$('panel').hidden||e.ctrlKey||e.metaKey||e.shiftKey)return;
  if($('dismiss').disabled||link.hash===location.hash)e.preventDefault();
  if(!$('dismiss').disabled&&link.hash===location.hash)closePanel();
},true);
window.addEventListener('hashchange',navigate);
setInterval(()=>{
  if(!scanning && !document.hidden && snapshot && $('panel').hidden) refresh();
},10000);

function testRoute() {
  if(page==='map'&&$('routes').chat){
    selectedKey=$('routes').chat.key;
    selectedModel=$('routes').chat.model;
  }
  const keys=chatKeys().map(k=>[k.id,keyName(k)]);
  const routes=routesFor('llm.chat');
  const models=[...routes.keys()].map(id=>[id,id]);
  if(snapshot.stand)lastLimit??=16;
  show(msg("Проверка маршрута"),
    "<label>"+msg("Модель")+"<select id=\"model\">"+options(models,selectedModel)+'</select></label>'+
    "<div class=\"fields\"><label>"+msg("Ключ доступа")+"<select id=\"grant\">"+options(keys,selectedKey)+'</select></label>'+
    stepper('limit',msg("Лимит токенов"),lastLimit??'')+'</div>'+
    '<p class="help tokenAdvice" id="previewHints"></p>'+
    (snapshot.stand?'':"<label>"+msg("Сценарий")+"<select id=\"simulation\">"+options([['',msg("Текущая нагрузка")],
      ...snapshot.nodes.map(n=>['node:'+n.id,msg("Отключить")+" "+n.id]),
      ...[...new Set(snapshot.nodes.map(n=>n.capacity_group))].map(id=>['group:'+id,msg("Занять пул")+" "+id])],'')+'</select></label>')+
    "<div role=\"status\" id=\"plan\"></div><div class=\"actions\"><p id=\"result\">"+msg("Предпросмотр не отправляет запрос модели.")+"</p>"+
    (snapshot.stand?"<button class=\"primary\" id=\"run\" disabled>"+msg("Отправить тест")+"</button>":
      '<button class="secondary" id="toChat" disabled>'+icon('chat')+msg("Открыть чат")+"</button>")+'</div>','route');
  const run=$('run'), plan=$('plan'), result=$('result');
  const controls=[$('model'),$('grant'),$('limit'),$('simulation')].filter(Boolean);
  let payload;
  async function preview() {
    const sequence=++planSequence;
    if(run)run.disabled=true;
    if($('toChat'))$('toChat').disabled=true;
    selectedKey=$('grant').value; selectedModel=$('model').value;
    const route=routes.get(selectedModel);
    $('previewHints').textContent=tokenAdvice(route.offers,snapshot.keys.find(k=>k.id===selectedKey),route.model);
    if(!$('limit').checkValidity()||($('limit').value&&!Number.isSafeInteger($('limit').valueAsNumber))){
      plan.textContent=msg("Укажите целое число.");
      return;
    }
    lastLimit=$('limit').value?$('limit').valueAsNumber:undefined;
    const chat={model:selectedModel,max_tokens:lastLimit,messages:[{role:'user',content:'Local test'}]};
    payload={key_id:selectedKey,model:selectedModel,operation:'llm.chat',profile:'openai.chat.v1',
      parameters:{messages:null,max_tokens:lastLimit},features:[],
      input_bytes:new TextEncoder().encode(JSON.stringify(chat)).length};
    result.textContent=msg("Предпросмотр не отправляет запрос модели.");
    plan.textContent=msg("Проверяем доступ…");
    try {
      const scenario=$('simulation')?.value;
      if(scenario)payload[scenario.startsWith('node:')?'offline':'busy_group']=scenario.slice(scenario.indexOf(':')+1);
      const live=await api(admin+'route-preview',payload);
      const data=live.simulation||live;
      if(sequence!==planSequence)return;
      const {model}=routes.get(selectedModel);
      const rows=model.offers.filter(isChat).map(o=>{
        const reject=data.rejected.find(item=>item.offering===o.id);
        const description=reject?state(reasonText(reject.reason),'warn'):
          data.selected===o.id?state(msg("Выбран"),'ok'):state(msg("Доступен"));
        return '<div class="row">'+code(o.node+(o.external?" "+msg("· внешний"):''))+description+'</div>';
      });
      plan.innerHTML="<h3>"+msg("Решение шлюза")+"</h3>"+(scenario?"<p>"+msg("Сейчас")+" "+code(live.selected||msg("нет маршрута"))+" "+msg("→ в сценарии")+" "+code(data.selected||msg("нет маршрута"))+'</p>':'')+rows.join('');
      if(!data.selected)result.textContent=msg("Нет подходящих узлов.");
      if(run)run.disabled=!data.selected;
      if($('toChat'))$('toChat').disabled=!!scenario||!data.selected;
    } catch(e) {
      if(sequence!==planSequence)return;
      plan.textContent=e.code==='output_limit'?msg("Превышен лимит клиента."):e.message==='404'?msg("Модель или ключ недоступны."):msg("Не удалось проверить маршрут.");
    }
  }
  for(const control of controls)control.oninput=preview;
  if($('toChat'))$('toChat').onclick=()=>openChat('',selectedModel,lastLimit,selectedKey,['llm.chat']);
  if(run)run.onclick=async()=>{
    run.disabled=true;
    controls.forEach(el=>el.disabled=true);
    result.textContent=msg("Выполняется запрос Chat…");
    try{
      const answer=await api('/run',payload);
      result.textContent='HTTP '+answer.code+" "+msg("· запрос")+" "+answer.id.slice(0,8);
      await refresh(true);
    }catch{
      result.textContent=msg("Не удалось подтвердить результат. Проверьте журнал.");
    }finally{
      controls.forEach(el=>el.disabled=false);
      run.disabled=false;
    }
  };
  preview();
}
$('test').onclick=testRoute;

// Live calls are independent of the history buffer. Keep the confirmation
// bound to the local UUID even when the list changes during a refresh.
async function refreshActive(){
  const root=$('activeRequests');
  if(!root||page!=='requests'||!snapshot||snapshot.stand||document.hidden||!$('panel').hidden||root.busy)return;
  root.busy=true;
  const session=token;
  try{
    const {requests}=await api(admin+'requests/active');
    if(!root.isConnected||session!==token)return;
    root.calls=requests;
    renderActive(root,requests,session);
  }catch{
    if(root.isConnected&&session===token){
      root.hidden=false;
      root.calls=null;
      root.markup=null;
      root.textContent=msg("Активные запросы недоступны");
    }
  }finally{root.busy=false}
}
function renderActive(root,requests,session){
  const matches=requests.filter(r=>(!filter||r.node===filter)&&[r.id,r.trace_id,r.model,r.node,r.operation,r.stage,...requestIdentity(r)]
    .join(' ').toLowerCase().includes(query.toLowerCase()));
  root.hidden=!matches.length;
  if(!matches.some(r=>r.id===root.confirming))root.confirming=null;
  const stages={routing:msg("Маршрутизация"),headers:msg("Ожидание узла"),body:msg("Чтение ответа"),sse:'SSE',websocket:'WebSocket',binary:msg("Передача"),stream:msg("Передача")};
  const active=document.activeElement;
  const action=active.hasAttribute('data-stop')?'[data-stop]':'button';
  const focus=root.contains(active)?active.closest('[data-call]')?.dataset.call:null;
  const html='<h2>'+msg("В работе")+' · '+matches.length+'</h2>'+matches.map(r=>{
    const stopping=r.stopping||root.pending===r.id;
    const warn=root.confirming===r.id&&!stopping;
    const actions=warn?'<button class="ui-button secondary" data-back>'+msg("Назад")+'</button>'+
      '<button class="ui-button secondary bad" data-stop>'+msg("Подтвердить отмену")+'</button>':
      '<button class="ui-button secondary" data-ask'+(stopping?' disabled':'')+'>'+(stopping?msg("Остановка…"):msg("Остановить"))+'</button>';
    return '<div class="liveRow" data-call="'+esc(r.id)+'"><div><strong>'+esc(r.model||r.operation||short(r.id))+'</strong>'+
      requestMeta(r)+'<small title="'+esc(r.id)+'">'+esc([r.node,r.operation,short(r.id)].filter(Boolean).join(' · '))+'</small></div>'+
      '<div>'+esc(stages[r.stage]||r.stage)+' <b class="liveTime"></b></div><div class="actions">'+actions+'</div>'+
      (warn?'<small>'+msg("ZATO закроет соединение. Вычисление на узле может продолжиться.")+'</small>':'')+'</div>';
  }).join('');
  if(root.markup!==html){
    root.innerHTML=html;
    root.markup=html;
    if(focus)root.querySelector('[data-call="'+CSS.escape(focus)+'"] '+action)?.focus({preventScroll:true});
  }
  root.querySelectorAll('.liveTime').forEach((el,i)=>{
    const time=matches[i].ms;
    el.textContent=time==null?'':' · '+number(Math.floor(time/1000))+' '+msg('с');
  });
  root.onclick=async e=>{
    const b=e.target.closest('button');
    if(!b||root.pending)return;
    const id=b.closest('[data-call]').dataset.call;
    root.confirming=b.hasAttribute('data-ask')?id:null;
    if(b.hasAttribute('data-stop')){
      root.pending=id;
      b.disabled=true;
      try{
        await api(admin+'requests/'+encodeURIComponent(id)+'/stop',{});
        if(session===token)toast(msg("Запрошена остановка"));
      }catch(error){
        if(session===token)toast(error.message==='404'?msg("Запрос уже завершён"):msg("Не удалось остановить запрос"));
      }finally{root.pending=null}
    }
    if(!root.isConnected||session!==token)return;
    if(b.hasAttribute('data-stop'))refreshActive();
    else renderActive(root,root.calls,session);
  };
}
setInterval(refreshActive,2000);
